use super::{Batch, History};
use crate::{Result, daemon, emit};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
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
impl Output {
    fn more(&self) -> bool {
        self.result["remaining"].as_u64().is_some_and(|n| n > 0)
    }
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
    pub(super) handoff: Option<i64>,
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
            handoff: None,
        }
    }

    fn steering(&mut self, c: &Connection) -> Result<bool> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("interrupted".into());
        }
        if self.handoff.is_some() {
            return Ok(false);
        }
        let version = daemon::work_version();
        if self.checked == Some(version) {
            return Ok(false);
        }
        let pending = c
            .prepare_cached(
                "SELECT 1 FROM inbox WHERE agent=?1 AND mode='steer' AND state='pending'
                 AND NOT EXISTS (SELECT 1 FROM model_handoffs WHERE agent=?1) LIMIT 1",
            )?
            .exists([self.agent])?;
        if !pending {
            self.checked = Some(version);
        }
        Ok(pending)
    }

    fn during_wait(&mut self, c: &Connection, checked: &mut Instant) -> Result<bool> {
        if self.steering(c)? {
            return Ok(true);
        }
        // Job supervisors commit notices in another process, outside work_version().
        if self.handoff.is_some() || checked.elapsed() < Duration::from_secs(1) {
            return Ok(false);
        }
        *checked = Instant::now();
        Ok(c.prepare_cached(
            "SELECT 1 FROM inbox i JOIN events e ON e.seq=i.seq
             WHERE i.agent=?1 AND i.state='pending' AND i.mode='queue'
             AND (e.key GLOB 'cron:*' OR e.key GLOB 'job:*:complete' OR e.key GLOB 'finish:*')
             AND NOT EXISTS (SELECT 1 FROM model_handoffs WHERE agent=?1) LIMIT 1",
        )?
        .exists([self.agent])?)
    }

    fn start(&self, id: String, args: Value, group: i64) -> Result<Pending> {
        let agent = self.agent;
        let cancel = self.shutdown;
        let handoff = self.handoff;
        let (tx, rx) = mpsc::channel();
        let call_id = id.clone();
        thread::Builder::new()
            .name("shell".into())
            .spawn_scoped(self.scope, move || {
                let start = Instant::now();
                let mut media = Vec::new();
                let partial = |result, media| {
                    let _ = tx.send(Output { result, media });
                };
                let mut result = daemon::worker_db()
                    .and_then(|db| {
                        Batch {
                            db: &db,
                            agent,
                            cancel,
                            id: &call_id,
                            handoff,
                        }
                        .run(
                            &args,
                            &mut media,
                            handoff.is_none().then_some(&partial),
                        )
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
            let mut data = json!({"id":id,"group":group,"name":call["name"],"preview":true});
            let mut result = if call["name"] != "shell" {
                json!({"isError":true,"error":"Unknown tool. Only shell is available."})
            } else if self.steering(c)? {
                json!({"isError":true,"status":"skipped","reason":"A new user message arrived before this call started."})
            } else {
                let worker = self.start(id, call["arguments"].take(), group)?;
                let mut checked = Instant::now();
                loop {
                    match worker.rx.recv_timeout(Duration::from_millis(30)) {
                        Ok(out) => {
                            if out.more() {
                                daemon::activity::background(self.agent, &worker.id, group);
                                self.pending.push(worker);
                            }
                            if !out.media.is_empty() {
                                data["media"] = Value::Array(out.media);
                            }
                            break out.result;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err("shell worker exited".into());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout)
                            if self.during_wait(c, &mut checked)? =>
                        {
                            daemon::activity::background(self.agent, &worker.id, group);
                            self.pending.push(worker);
                            break json!({"isError":false,"status":"backgrounded","message":"Still running. The result will arrive separately."});
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
            };
            if i + 1 == count {
                result["meter"] = history.meter.brief();
                if result["meter"]["input"]
                    .as_u64()
                    .is_some_and(|n| n >= history.meter.hard)
                    && let Some(instruction) = result["meter"]
                        .as_object_mut()
                        .unwrap()
                        .remove("context_reminder")
                    && !c
                        .prepare_cached(
                            "SELECT 1 FROM events WHERE agent=? AND seq>? AND kind='context'",
                        )?
                        .exists((self.agent, group))?
                {
                    result["instruction"] = instruction;
                }
            }
            if let Some(seq) = self.handoff {
                data["handoff"] = seq.into();
            }
            data["isError"] = result["isError"].clone();
            emit(c, self.agent, "tool", &result.to_string(), Some(&data))?;
        }
        Ok(())
    }

    pub fn idle(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn collect(&mut self, c: &Connection, wait: bool) -> Result<bool> {
        let mut completed = false;
        let mut checked = Instant::now();
        if wait && !self.pending.is_empty() {
            emit(c, self.agent, "background", "", None)?;
        }
        loop {
            for i in (0..self.pending.len()).rev() {
                let call = &self.pending[i];
                loop {
                    let mut out = match call.rx.try_recv() {
                        Ok(output) => output,
                        Err(TryRecvError::Disconnected) => {
                            return Err("background shell worker exited".into());
                        }
                        Err(TryRecvError::Empty) => break,
                    };
                    let more = out.more();
                    out.result["background_call"] = call.id.clone().into();
                    let mut data = json!({"group":call.group,"preview":true});
                    if !out.media.is_empty() {
                        data["attachments"] = Value::Array(out.media);
                    }
                    // The first result or a steer already answered the provider's tool ID.
                    emit(
                        c,
                        self.agent,
                        "tool_result",
                        &out.result.to_string(),
                        Some(&data),
                    )?;
                    completed = true;
                    if !more {
                        daemon::activity::collected(self.agent, &call.id);
                        self.pending.swap_remove(i);
                        break;
                    }
                }
            }
            if completed || !wait || self.pending.is_empty() || self.during_wait(c, &mut checked)? {
                return Ok(completed);
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
}
