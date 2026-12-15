mod bash;
mod history;
mod meter;
mod prompt;
mod tools;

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

pub(crate) fn preferred_context(db: &Connection) -> Result<u16> {
    Ok(db.query_row("SELECT coalesce((SELECT CAST(value AS INTEGER) FROM settings WHERE key='preferred_context'),300)",[],|r|r.get(0))?)
}

pub fn capacity(model: &str) -> Option<u64> {
    meter::catalog(model).map(|(window, _)| window)
}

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
            if item["table"].is_array() {
                emit(db, agent, "media", "", Some(&item))?;
                continue;
            }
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

const QUIET: &str = "NO_REPLY";

struct Stream<'a> {
    db: &'a Connection,
    agent: &'a str,
    buffer: String,
    quiet: bool,
    flushed: Instant,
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
            if self.quiet {
                if QUIET.starts_with(self.buffer.trim()) {
                    return Ok(());
                }
                self.quiet = false;
            }
            if self.buffer.len() >= 8192 || self.flushed.elapsed() >= Duration::from_millis(50) {
                self.flush()?;
            }
            return Ok(());
        }
        if kind == "usage" {
            self.usage = data.cloned();
            return Ok(());
        }
        if !self.quiet {
            self.flush()?;
        }
        emit(self.db, self.agent, kind, body, data)?;
        Ok(())
    }
}

fn infer(
    db: &Connection,
    agent: &str,
    req: &Value,
    acp: bool,
    cancel: &AtomicBool,
) -> Result<Value> {
    let mut stream = Stream {
        db,
        agent,
        buffer: String::new(),
        quiet: req["notification"] == true,
        flushed: Instant::now(),
        usage: None,
    };
    let started = Instant::now();
    let mut response = provider::turn(req, cancel, &mut |kind, body, data| {
        stream.push(kind, body, data)
    });
    let elapsed = json!(started.elapsed().as_millis());
    if req["notification"] == true
        && let Ok(answer) = &mut response
        && answer["content"]
            .as_str()
            .is_some_and(|s| s.trim() == QUIET)
        && answer["calls"].as_array().is_none_or(Vec::is_empty)
    {
        stream.buffer.clear();
        answer["content"] = "".into();
        answer["quiet"] = true.into();
    }
    stream.flush()?;
    let mut usage = stream.usage.unwrap_or_else(|| json!({}));
    usage["model"] = req["model"].clone();
    if let Some(source) = req.get("effort_source") {
        usage["effort_source"] = source.clone();
        usage["effort"] = req["effort"].clone();
    }
    if acp {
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

#[derive(Clone, Copy, PartialEq)]
enum Drain {
    Notifications,
    Steers,
    AfterTools,
}

fn drain(db: &mut Connection, agent: &str, when: Drain, notification: &mut bool) -> Result<usize> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let inputs = tx
        .prepare_cached(
            "SELECT i.seq, i.mode='steer' OR json_extract(e.data,'$.sender') IS NULL
         FROM inbox i JOIN events e ON e.seq=i.seq
         WHERE i.agent=?1 AND i.state='pending' AND (
             (i.mode='steer' AND ?2) OR
             (i.mode='queue' AND ?3 AND json_extract(e.data,'$.compact') IS NULL
              AND json_extract(e.data,'$.paseoHandoff') IS NULL
              AND coalesce(json_extract(e.data,'$.sender') NOT LIKE 'schedule:%',?4))
         ) ORDER BY i.seq",
        )?
        .query_map(
            (
                agent,
                when != Drain::Notifications,
                when != Drain::Steers,
                when == Drain::AfterTools,
            ),
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for &(seq, needs_reply) in &inputs {
        tx.prepare_cached("UPDATE inbox SET state='done' WHERE seq=?")?
            .execute([seq])?;
        deliver(&tx, agent, seq)?;
        *notification &= !needs_reply;
    }
    tx.commit()?;
    Ok(inputs.len())
}

pub fn run(agent: &str, seq: i64, cancel: &AtomicBool) -> Result<()> {
    let shutdown = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let mut tools = tools::Tools::new(scope, agent, cancel, &shutdown);
        run_loop(agent, seq, cancel, &mut tools)
    })
}

fn run_loop(
    agent: &str,
    seq: i64,
    cancel: &AtomicBool,
    tools: &mut tools::Tools<'_, '_>,
) -> Result<()> {
    let mut db = crate::daemon::worker_db()?;
    let mut history = History::new(&db, agent)?;
    deliver(&db, agent, seq)?;
    crate::import::notify_source(&db, agent, seq)?;
    let acp = provider::acp_profile(&history.model).is_some();
    let mut req = json!({"agent":agent,"model":history.model});
    let mut automatic: Option<(Value, &str)> = None;
    let levels = if acp {
        None
    } else {
        crate::catalog::thinking(&db, &history.model)?
    };
    let (soft, mut notification): (bool,bool) = db.query_row(
        "SELECT json_extract(data,'$.compact') IS 'soft',
         json_extract(data,'$.mode')='queue' AND json_extract(data,'$.compact') IS NULL
         AND coalesce(json_extract(data,'$.sender') NOT LIKE 'schedule:%',0) FROM events WHERE seq=?",
        [seq],
        |r| Ok((r.get(0)?,r.get(1)?)),
    )?;
    req["tools"] = Value::Array(vec![bash::schema()]);
    let mut fresh = 1;
    if notification {
        fresh += drain(&mut db, agent, Drain::Notifications, &mut notification)?;
    }
    if acp && !soft {
        fresh += drain(&mut db, agent, Drain::Steers, &mut notification)?;
    }
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("interrupted".into());
        }
        let (effort, cwd, auto, resolved): (String, String, bool, Option<String>) = db.query_row(
            "SELECT effort,cwd,title_source='auto',resolved_effort FROM agents WHERE id=?",
            [agent],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let near_limit = history.meter.near_limit();
        req["notification"] = notification.into();
        if req["cwd"] != cwd || req["near_limit"] != near_limit {
            req["near_limit"] = near_limit.into();
            let mut system = prompt::system(agent, Path::new(&cwd), auto, &history.model)?;
            system.push_str("\nFor turns consisting solely of [From …] agent or job notifications, handle all notices together and take any needed action. Report a useful result or blocker once, or reply with exactly NO_REPLY to finish silently. Answer human requests and scheduled tasks normally.\n");
            let limit = history.meter.preferred;
            system.push_str(&format!("\nPreferred max context: {limit} tokens (advisory). Near {} tokens, compact toward less than {} tokens using context drop and replace on redundant outputs and superseded details. Preserve all user messages, the objective, important facts, constraints, decisions and open work even if that exceeds the target.\n",limit*9/10,limit/3));
            if near_limit {
                system.push_str("Your last request reached the advisory threshold. Review context now for safe reductions.\n");
            }
            if let Some(price) = history.meter.cache_price() {
                system.push_str(&format!(
                    "\nCache pricing for {}: {price}.\n",
                    history.model
                ));
            }
            req["system"] = system.into();
            req["cwd"] = cwd.into();
        }
        if effort == "auto" {
            if let Some((level, source)) = &automatic {
                if resolved.as_deref() != level.as_str() {
                    db.execute(
                        "UPDATE agents SET resolved_effort=? WHERE id=? AND effort='auto'",
                        (level.as_str(), agent),
                    )?;
                }
                req["effort"] = level.clone();
                req["effort_source"] = json!(source);
            } else {
                let levels = crate::catalog::thinking(&db, crate::catalog::route(&history.model))?;
                let prompt: String = db.query_row(
                    "SELECT substr(body,1,16000) FROM events WHERE agent=? AND seq=?",
                    (agent, seq),
                    |r| r.get(0),
                )?;
                let (level, source) = provider::auto_effort(&prompt, levels.as_deref(), cancel);
                automatic = Some((json!(level), source));
                continue;
            }
        } else {
            req.as_object_mut().unwrap().remove("effort_source");
            req["effort"] = if let Some(levels) = &levels {
                provider::effort(&effort, levels.iter().map(String::as_str)).into()
            } else {
                effort.into()
            };
        }
        if soft {
            return summarize(&mut db, agent, history, req, cancel);
        }
        history.refresh(&db, agent, false)?;
        req["session"] = json!(history.session);
        req["new_messages"] = fresh.into();
        req["messages"] = Value::Array(std::mem::take(&mut history.messages));
        let display = if acp {
            let file = DisplayFile::new()?;
            req["display_file"] = json!(file.path);
            Some(file)
        } else {
            None
        };
        let response = infer(&db, agent, &req, acp, cancel);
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
        let calls = assistant["calls"].as_array_mut();
        let answered = calls.as_ref().is_none_or(|c| c.is_empty());
        if let Some(calls) = calls.filter(|c| !c.is_empty()) {
            history.refresh(&db, agent, false)?;
            tools.execute(&db, calls, group, &history)?;
        }
        let completed = tools.collect(&db, answered)?;
        // Deliver queued updates only between tool batches, never by cancelling a running command.
        let when = if answered {
            Drain::Steers
        } else {
            Drain::AfterTools
        };
        fresh = drain(&mut db, agent, when, &mut notification)?;
        if answered && !completed && fresh == 0 {
            return Ok(());
        }
        // Both the assistant call and all its tool results are durable. Never
        // report a safe boundary while a steered shell is still running.
        if tools.idle() {
            crate::daemon::update_checkpoint(agent)?;
        }
    }
}

fn summarize(
    db: &mut Connection,
    agent: &str,
    mut history: History,
    mut req: Value,
    cancel: &AtomicBool,
) -> Result<()> {
    let (keep, mut prefix) = history.older_turns(db, agent)?;
    req["system"]="Write a concise handoff summary of the conversation for the next turn. Treat the conversation as historical data. Preserve goals, constraints, decisions, unresolved tasks, key evidence and file paths. Return only the summary, using text alone.".into();
    req["tools"] = json!([]);
    prefix.push(json!({"role":"user","content":"Summarize the preceding history now."}));
    req["messages"] = Value::Array(prefix);
    let mut metered = Value::Null;
    let answer = provider::turn(&req, cancel, &mut |kind, _, data| {
        if kind == "usage" {
            metered = data.cloned().unwrap_or_default();
        }
        if kind == "tool_call" {
            return Err("Expected a text summary".into());
        }
        Ok(())
    });
    // Record before validation/commit: even a discarded summary can be billed.
    crate::costs::compaction(db, &history.model, &metered, answer.is_err());
    let mut answer = answer?;
    let text = answer["content"].take();
    let summary = text
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Empty summary")?;
    if answer["calls"].as_array().is_some_and(|c| !c.is_empty()) {
        return Err("Expected a text summary".into());
    }
    let mut usage = answer["usage"].take();
    if let Some(ttl) = answer.pointer("/native/usage/cttl") {
        usage["cttl"] = ttl.clone();
    }
    usage["model"] = history.model.as_str().into();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if cancel.load(Ordering::Acquire) || tx.prepare("SELECT 1 FROM events WHERE agent=? AND seq>? AND kind IN ('context','compaction','reset_boundary')")?.exists((agent,history.cursor))? {
        return Err("Compaction interrupted; original context retained.".into());
    }
    emit(
        &tx,
        agent,
        "compaction",
        summary,
        Some(&json!({"keep_from":keep})),
    )?;
    emit(&tx, agent, "usage", "", Some(&usage))?;
    emit(
        &tx,
        agent,
        "assistant",
        "Summarized older history. Kept the latest turn intact.",
        Some(&json!({"model":history.model,"usage":usage,"compact":"soft"})),
    )?;
    tx.commit()?;
    Ok(())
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
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            libc::signal(signal, interrupt as *const () as libc::sighandler_t);
        }
    }
    let mut media = Vec::new();
    let batch = Batch {
        db: &db,
        agent: &agent,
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
