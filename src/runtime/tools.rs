use super::{Batch, History};
use crate::{Result, daemon, db, emit};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, Scope},
    time::{Duration, Instant},
};

struct Output {
    result: Value,
    media: Vec<Value>,
}
struct Pending {
    id: String,
    group: i64,
    rx: Receiver<Output>,
}

pub(super) struct Tools<'s, 'env> {
    scope: &'s Scope<'s, 'env>,
    agent: &'env str,
    cancel: &'env AtomicBool,
    shutdown: &'env AtomicBool,
    pending: Vec<Pending>,
    checked: Option<u64>,
}
impl Drop for Tools<'_, '_> {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
    }
}
impl<'s, 'env> Tools<'s, 'env> {
    pub fn new(
        scope: &'s Scope<'s, 'env>,
        agent: &'env str,
        cancel: &'env AtomicBool,
        shutdown: &'env AtomicBool,
    ) -> Self {
        Self {
            scope,
            agent,
            cancel,
            shutdown,
            pending: Vec::new(),
            checked: None,
        }
    }

    fn steering(&mut self, c: &Connection) -> Result<bool> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("interrupted".into());
        }
        let version = daemon::work_version();
        if self.checked == Some(version) {
            return Ok(false);
        }
        let pending = c
            .prepare_cached(
                "SELECT 1 FROM inbox WHERE agent=? AND mode='steer' AND state='pending' LIMIT 1",
            )?
            .exists([self.agent])?;
        if !pending {
            self.checked = Some(version);
        }
        Ok(pending)
    }

    fn start(&self, cwd: &Path, id: String, args: Value, group: i64) -> Result<Pending> {
        let agent = self.agent;
        let cancel = self.shutdown;
        let cwd = cwd.to_owned();
        let (tx, rx) = mpsc::channel();
        let call_id = id.clone();
        thread::Builder::new()
            .name("shell".into())
            .spawn_scoped(self.scope, move || {
                let start = Instant::now();
                let mut media = Vec::new();
                let mut result = db()
                    .and_then(|db| {
                        Batch {
                            db: &db,
                            agent,
                            cwd: &cwd,
                            cancel,
                            id: &call_id,
                        }
                        .run(&args, &mut media)
                    })
                    .unwrap_or_else(|e| json!({"isError":true,"error":e.to_string()}));
                result["tool_ms"] = json!(start.elapsed().as_millis());
                let _ = tx.send(Output { result, media });
            })?;
        Ok(Pending { id, group, rx })
    }

    pub fn execute(
        &mut self,
        c: &Connection,
        cwd: &Path,
        calls: &mut [Value],
        group: i64,
        history: &History,
    ) -> Result<()> {
        let count = calls.len();
        for (i, call) in calls.iter_mut().enumerate() {
            let id = call["id"]
                .as_str()
                .ok_or("missing provider call ID")?
                .to_owned();
            let mut data = json!({"id":id,"group":group,"name":call["name"]});
            let mut result = if call["name"] != "shell" {
                json!({"isError":true,"error":"Unknown tool. Only shell is available."})
            } else if self.steering(c)? {
                json!({"isError":true,"status":"skipped","reason":"A new user message arrived before this call started."})
            } else {
                let worker = self.start(cwd, id, call["arguments"].take(), group)?;
                loop {
                    match worker.rx.recv_timeout(Duration::from_millis(30)) {
                        Ok(out) => {
                            if !out.media.is_empty() {
                                data["media"] = Value::Array(out.media);
                            }
                            break out.result;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err("shell worker exited".into());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) if self.steering(c)? => {
                            self.pending.push(worker);
                            break json!({"isError":false,"status":"backgrounded","message":"Still running. The result will arrive separately. Do not repeat this call."});
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
            };
            if i + 1 == count {
                result["meter"] = history.meter.report(&history.model);
            }
            data["isError"] = result["isError"].clone();
            emit(c, self.agent, "tool", &result.to_string(), Some(&data))?;
        }
        Ok(())
    }

    pub fn collect(&mut self, c: &Connection, wait: bool) -> Result<bool> {
        let mut completed = false;
        if wait && !self.pending.is_empty() {
            emit(c, self.agent, "background", "", None)?;
        }
        loop {
            for i in (0..self.pending.len()).rev() {
                let mut out = match self.pending[i].rx.try_recv() {
                    Ok(output) => output,
                    Err(TryRecvError::Disconnected) => {
                        return Err("background shell worker exited".into());
                    }
                    Err(TryRecvError::Empty) => continue,
                };
                let call = self.pending.remove(i);
                out.result["background_call"] = call.id.into();
                let mut data = json!({"group":call.group});
                if !out.media.is_empty() {
                    data["attachments"] = Value::Array(out.media);
                }
                // The original tool ID was already answered before the steer.
                emit(
                    c,
                    self.agent,
                    "tool_result",
                    &out.result.to_string(),
                    Some(&data),
                )?;
                completed = true;
            }
            if completed || !wait || self.pending.is_empty() || self.steering(c)? {
                return Ok(completed);
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
}
