mod bash;
mod history;
mod meter;
mod prompt;

use crate::{Result, db, emit, home, id, provider};
use bash::Batch;
use history::{History, model_image};
pub use history::{context, fork};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct DisplayFile {
    path: PathBuf,
}

impl DisplayFile {
    fn new() -> Result<Self> {
        let path = home().join(format!("display-{}.jsonl", id()));
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self { path })
    }

    fn collect(&self, db: &Connection, agent: &str, media: &mut Vec<Value>) -> Result<()> {
        let file = fs::File::open(&self.path)?;
        for line in BufReader::new(file).lines() {
            let item: Value = serde_json::from_str(&line?)?;
            let path = item["path"]
                .as_str()
                .ok_or("display did not return a path")?;
            emit(db, agent, "media", path, Some(&item))?;
            if model_image(&item) {
                media.push(item);
            }
        }
        Ok(())
    }
}

impl Drop for DisplayFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct Stream<'a> {
    db: &'a Connection,
    agent: &'a str,
    buffer: String,
    flushed: Instant,
    session: Option<String>,
    usage: Option<Value>,
}

impl Stream<'_> {
    fn flush(&mut self) -> Result<()> {
        if !self.buffer.is_empty() {
            emit(self.db, self.agent, "delta", &self.buffer, None)?;
            self.buffer.clear();
            self.flushed = Instant::now();
        }
        Ok(())
    }

    fn push(&mut self, kind: &str, body: &str, data: Option<&Value>) -> Result<()> {
        if kind == "delta" {
            self.buffer.push_str(body);
            if self.buffer.len() >= 8192 || self.flushed.elapsed() >= Duration::from_millis(50) {
                self.flush()?;
            }
            return Ok(());
        }
        self.flush()?;
        if kind == "usage" {
            self.usage = data.cloned();
            return Ok(());
        }
        if kind == "session" {
            if self.session.as_deref() == Some(body) {
                return Ok(());
            }
            self.session = Some(body.to_owned());
        }
        emit(self.db, self.agent, kind, body, data)?;
        Ok(())
    }
}

fn infer(db: &Connection, agent: &str, req: &Value, cancel: &AtomicBool) -> Result<Value> {
    let mut stream = Stream {
        db,
        agent,
        buffer: String::new(),
        flushed: Instant::now(),
        session: req["session"].as_str().map(str::to_owned),
        usage: None,
    };
    let started = Instant::now();
    let mut response = provider::turn(req, cancel, &mut |kind, body, data| {
        stream.push(kind, body, data)
    });
    let elapsed = json!(started.elapsed().as_millis());
    stream.flush()?;
    if let Ok(msg) = &response
        && let Some(session) = msg["session"].as_str()
    {
        stream.push("session", session, None)?;
    }
    let mut usage = stream.usage.unwrap_or_else(|| json!({}));
    usage["model"] = req["model"].clone();
    if req["model"] == "neon" {
        // ACP wraps a whole agent turn, not an observable individual inference.
        usage["agy_turn_ms"] = elapsed;
    } else {
        usage["request_ms"] = elapsed;
        usage["cached_prefix_tokens"] = usage["cached"].clone();
    }
    if let Ok(msg) = &mut response {
        msg["usage"] = usage.clone();
    } else {
        usage["failed"] = true.into();
    }
    emit(db, agent, "usage", "", Some(&usage))?;
    response
}

fn deliver(db: &Connection, agent: &str, seq: i64) -> Result<()> {
    emit(db, agent, "delivery", "", Some(&json!({"seq":seq})))?;
    Ok(())
}

fn steer(db: &mut Connection, agent: &str) -> Result<usize> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut inputs = tx.prepare_cached("UPDATE inbox SET state='done' WHERE agent=? AND mode='steer' AND state='pending' RETURNING seq")?
        .query_map([agent],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    inputs.sort_unstable();
    for &seq in &inputs {
        deliver(&tx, agent, seq)?;
    }
    tx.commit()?;
    Ok(inputs.len())
}

fn execute(batch: Batch<'_>, call: &Value, group: i64, report: Option<&History>) -> Result<()> {
    let started = Instant::now();
    let mut media = Vec::new();
    let mut result = if call["name"] != "shell" {
        json!({"isError":true,"error":"Unknown tool. Only shell is available."})
    } else {
        batch
            .run(&call["arguments"], &mut media)
            .unwrap_or_else(|e| json!({"isError":true,"error":e.to_string()}))
    };
    result["tool_ms"] = json!(started.elapsed().as_millis());
    if let Some(history) = report {
        result["meter"] = history.meter.report(&history.model);
    }
    let mut data =
        json!({"id":batch.id,"name":call["name"],"group":group,"isError":result["isError"]});
    if !media.is_empty() {
        data["media"] = Value::Array(media);
    }
    emit(
        batch.db,
        batch.agent,
        "tool",
        &result.to_string(),
        Some(&data),
    )?;
    Ok(())
}

pub fn run(agent: &str, seq: i64, cancel: &AtomicBool) -> Result<()> {
    let mut db = db()?;
    let (cwd, auto, effort): (String, bool, String) = db.query_row(
        "SELECT cwd,title_source='auto',effort FROM agents WHERE id=?",
        [agent],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let cwd = Path::new(&cwd);
    let mut history = History::new(&db, agent)?;
    deliver(&db, agent, seq)?;
    let neon = history.model == "neon";
    let mut req = json!({"agent":agent,"cwd":cwd,"model":history.model,"effort":effort});
    req["tools"] = Value::Array(vec![bash::schema()]);
    req["system"] = prompt::system(agent, cwd, auto, &history.model)?.into();
    let mut fresh = 1;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("interrupted".into());
        }
        history.refresh(&db, agent, false)?;
        req["session"] = json!(history.session);
        req["new_messages"] = fresh.into();
        req["messages"] = Value::Array(std::mem::take(&mut history.messages));
        let display = if neon {
            let file = DisplayFile::new()?;
            req["display_file"] = json!(file.path);
            Some(file)
        } else {
            None
        };
        let response = infer(&db, agent, &req, cancel);
        if let Some(display) = display {
            display.collect(&db, agent, &mut Vec::new())?;
        }
        let mut assistant = response?;
        history.messages = std::mem::take(req["messages"].as_array_mut().unwrap());
        let body = assistant["content"].take();
        let data = assistant
            .as_object_mut()
            .ok_or("provider did not return a message")?;
        data.remove("role");
        data.remove("content");
        data.insert("model".into(), history.model.as_str().into());
        let group = emit(
            &db,
            agent,
            "assistant",
            body.as_str().unwrap_or_default(),
            Some(&assistant),
        )?;
        let calls = assistant["calls"].as_array().map_or(&[][..], Vec::as_slice);
        if !calls.is_empty() {
            history.refresh(&db, agent, false)?;
            for (i, call) in calls.iter().enumerate() {
                let batch = Batch {
                    db: &db,
                    agent,
                    cwd,
                    cancel,
                    id: call["id"].as_str().ok_or("missing provider call ID")?,
                };
                execute(
                    batch,
                    call,
                    group,
                    (i + 1 == calls.len()).then_some(&history),
                )?;
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("interrupted".into());
        }
        fresh = steer(&mut db, agent)?;
        if calls.is_empty() && fresh == 0 {
            return Ok(());
        }
    }
}

static CLI_CANCEL: AtomicBool = AtomicBool::new(false);
extern "C" fn interrupt(_: libc::c_int) {
    CLI_CANCEL.store(true, Ordering::Relaxed);
}

pub fn shell(args: &[String]) -> Result<Value> {
    let [json] = args else {
        return Err("plywake shell JSON|-".into());
    };
    if matches!(json.as_str(), "help" | "-h" | "--help") {
        return Ok(bash::schema());
    }
    let args: Value = if json == "-" {
        serde_json::from_reader(io::stdin().lock())?
    } else {
        serde_json::from_str(json)?
    };
    let db = db()?;
    let agent = env::var("PLYWAKE_AGENT")?;
    let id = id();
    let cwd = env::current_dir()?;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            libc::signal(signal, interrupt as *const () as libc::sighandler_t);
        }
    }
    let mut media = Vec::new();
    let batch = Batch {
        db: &db,
        agent: &agent,
        cwd: &cwd,
        cancel: &CLI_CANCEL,
        id: &id,
    };
    let started = Instant::now();
    let mut result = batch.run(&args, &mut media)?;
    result["tool_ms"] = json!(started.elapsed().as_millis());
    if !media.is_empty() {
        result["media"] = Value::Array(media);
    }
    Ok(result)
}
