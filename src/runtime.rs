mod bash;
mod handoff;
mod history;
mod meter;
pub(crate) mod prompt;
pub(crate) mod reply;
mod title;
mod tools;

use crate::{Result, db, emit, home, id, provider};
use bash::Batch;
pub(crate) use handoff::{Preparation, apply_handoff, cache_window, prepare_context};
use history::History;
pub use history::{context, fork};
pub(crate) use history::{full_messages, replay_start};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(crate) fn context_input(usage: &Value) -> Option<u64> {
    if usage["agy_turn_ms"].is_number() {
        usage["context_used"].as_u64()
    } else {
        usage["input"].as_u64()
    }
}

pub(crate) fn preferred_context(db: &Connection) -> Result<u16> {
    Ok(db.query_row("SELECT coalesce((SELECT CAST(value AS INTEGER) FROM settings WHERE key='preferred_context'),300)",[],|r|r.get(0))?)
}

pub(crate) fn hard_context(db: &Connection) -> Result<u16> {
    Ok(db.query_row("SELECT coalesce((SELECT CAST(value AS INTEGER) FROM settings WHERE key='hard_context'),600)",[],|r|r.get(0))?)
}

pub(crate) fn hard_limit(db: &Connection, window: Option<u64>) -> Result<u64> {
    let configured = u64::from(hard_context(db)?) * 1000;
    Ok(window.map_or(configured, |n| configured.min(n * 9 / 10)))
}

pub fn capacity(model: &str) -> Option<u64> {
    match crate::catalog::route(model) {
        "openai/gpt-6.3-astra" | "openai/gpt-6.2-sol" | "openai-codex/gpt-6.3-astra" => {
            Some(922_000)
        }
        "openai-codex/gpt-6.2-sol" => Some(500_000),
        "anthropic/claude-opus-5-6"
        | "anthropic/claude-opus-5-5"
        | "anthropic/claude-sonnet-5-6"
        | "anthropic/claude-fable-5-2" => Some(1_000_000),
        "antigravity-cli/gemini-4-neon" | "agy2/gemini-4-neon" => Some(1_048_576),
        _ => None,
    }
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
            let mut item: Value = serde_json::from_str(&line?)?;
            if let Some(image) = item.get_mut("inspect") {
                media.push(image.take());
                continue;
            }
            if item["table"].is_array() {
                emit(db, agent, "media", "", Some(&item))?;
                continue;
            }
            let path = item["path"]
                .as_str()
                .ok_or("display did not return a path")?;
            emit(db, agent, "media", path, Some(&item))?;
        }
        Ok(())
    }
}

impl Drop for DisplayFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(crate) const EVENT_WAKE: &str = "EXISTS(SELECT 1 FROM jobs INDEXED BY pending_job_notices WHERE owner=a.id AND notified=0
    UNION ALL SELECT 1 FROM subscriptions s JOIN agents t ON t.id=s.target WHERE s.owner=a.id AND t.state='running'
    UNION ALL SELECT 1 FROM agents WHERE parent=a.id AND state='running'
    UNION ALL SELECT 1 FROM file_requests WHERE agent=a.id AND state='pending')";

const STOP_CHECK: &str = "Private check: compare each outstanding user goal with the actual result, including after a wake. A progress report or handoff doesn't finish the goal. Continue unfinished work now, choosing safe next steps within your authority. Never bypass approvals. If only the user can unblock you, make the exact decision visible here once. For each wait, check that its wake tracks the actual dependency, not just a timer or unrelated job. Fix stale checks now. End with <stop/> alone on its line. For routine updates and unchanged waits, send nothing else.";
const NO_WAKE_CHECK: &str =
    "No active wake from a job, agent watch, running child or schedule targets this chat. ";
const PROGRESS_CHECK: &str = "Your last message was temporary progress. If it contained an undelivered answer or question, send just that inside <reply> and </reply>, each tag on its own line. Keep prior replies and work notes out. ";
const DIRECT_CHECK: &str = "The user messaged you directly in this chat and you haven't published a reply here. Parent IPC is internal. Answer the user here inside <reply> and </reply> unless they requested silence. ";
const SILENT_CHECK: &str = "Silence only controls what the user sees. ";
const JOB_CHECK: &str = "You launched background work with completion notifications disabled. Those jobs will not wake you. ";

struct Stream<'a> {
    db: &'a Connection,
    agent: &'a str,
    buffer: String,
    parser: reply::Parser,
    flushed: Instant,
    usage: Option<Value>,
}

impl Stream<'_> {
    fn flush(&mut self, finished: bool) -> Result<()> {
        let end = self.parser.feed(&self.buffer, finished, |phase, text| {
            emit(
                self.db,
                self.agent,
                "delta",
                text,
                Some(&json!({"reply_phase":phase})),
            )?;
            Ok(())
        })?;
        if end > 0 {
            self.buffer.drain(..end);
            self.flushed = Instant::now();
        }
        Ok(())
    }

    fn push(&mut self, kind: &str, body: &str, data: Option<&Value>) -> Result<()> {
        if kind == "delta" {
            self.buffer.push_str(body);
            if self.buffer.len() >= 8192 || self.flushed.elapsed() >= Duration::from_millis(50) {
                self.flush(false)?;
            }
            return Ok(());
        }
        if kind == "usage" {
            self.usage = data.cloned();
            return Ok(());
        }
        if kind == "activity" && data.is_some_and(|d| d["retryAt"].is_number()) {
            self.buffer.clear();
            self.parser = reply::Parser::default();
        } else {
            self.flush(false)?;
        }
        emit(self.db, self.agent, kind, body, data)?;
        Ok(())
    }
}

fn infer(
    db: &Connection,
    agent: &str,
    req: &mut Value,
    acp: bool,
    history: &mut History,
    cancel: &AtomicBool,
    turn_cost: &mut Option<f64>,
) -> Result<Value> {
    let mut stream = Stream {
        db,
        agent,
        buffer: String::new(),
        parser: reply::Parser::default(),
        flushed: Instant::now(),
        usage: None,
    };
    let checking = req["stop_check"].is_string();
    if let Some(prefix) = req["stop_check"].as_str() {
        history
            .messages
            .push(json!({"role":"user","content":format!("{prefix}{STOP_CHECK}")}));
    }
    req["messages"] = Value::Array(std::mem::take(&mut history.messages));
    let started = Instant::now();
    let mut context_used = None;
    let mut response = provider::turn(
        db,
        req,
        if history.handoff.is_some() {
            None
        } else {
            history.session.as_ref()
        },
        cancel,
        &mut |kind, body, data| {
            if kind == "activity"
                && let Some(update) = data
                && update["sessionUpdate"] == "usage_update"
                && let Some(used) = update["used"].as_u64()
            {
                context_used = Some(used);
            }
            if history.handoff.is_some() && kind != "usage" {
                return Ok(());
            }
            stream.push(kind, body, data)
        },
    );
    history.messages = std::mem::take(req["messages"].as_array_mut().unwrap());
    if checking {
        history.messages.pop();
    }
    let elapsed = json!(started.elapsed().as_millis());
    stream.flush(response.is_ok())?;
    let mut usage = stream.usage.unwrap_or_else(|| json!({}));
    usage["model"] = req["model"].clone();
    if let Some(generation) = history.handoff {
        usage["handoff"] = generation.into();
    }
    history.meter.hard = hard_limit(db, history.meter.window)?;
    history.meter.preferred =
        (u64::from(preferred_context(db)?) * 1000).min(history.meter.window.unwrap_or(u64::MAX));
    if let Some(window) = history.meter.window {
        usage["context_window"] = window.into();
    }
    if acp {
        usage["agy_turn_ms"] = elapsed;
        usage["context_used"] = context_used.into();
    } else {
        usage["request_ms"] = elapsed;
        usage["cached_prefix_tokens"] = usage["cached"].clone();
    }
    if let Some(reminder) = history.meter.reminder(&usage) {
        usage["context_reminder"] = reminder.into();
    }
    if let Some(source) = req.get("effort_source") {
        usage["effort_source"] = source.clone();
        usage["effort"] = req["effort"].clone();
    }
    if response.is_ok() || usage["input"].is_number() {
        history.meter.feedback(&mut usage, turn_cost);
    }
    if let Ok(msg) = &mut response {
        msg["usage"] = usage.clone();
    } else {
        usage["failed"] = true.into();
    }
    emit(db, agent, "usage", "", Some(&usage))?;
    response
}

fn infer_with_recovery(
    db: &mut Connection,
    agent: &str,
    req: &mut Value,
    acp: bool,
    history: &mut History,
    cancel: &AtomicBool,
    turn_cost: &mut Option<f64>,
) -> Result<Value> {
    let error = match infer(db, agent, req, acp, history, cancel, turn_cost) {
        Err(e) if e.is::<provider::ContextOverflow>() && !cancel.load(Ordering::Acquire) => e,
        other => return other,
    };
    let cursor = history.cursor;
    let prompt = history.prompt.take().unwrap();
    let ids = history.overflow_retry(db, agent)?;
    if ids.is_empty() || history::changed(db, agent, cursor)? {
        return Err(error);
    }
    emit(
        db,
        agent,
        "activity",
        "Context full; retrying without older tool exchanges",
        None,
    )?;
    let notice = "Earlier tool exchanges omitted to fit the context window. Use ply context list/read for original evidence before repeating work.";
    req["system"] = format!("{}\n{notice}", prompt.current()?).into();
    let answer = infer(db, agent, req, acp, history, cancel, turn_cost)?;

    // Never persist a speculative reduction after another rejection, a stop,
    // or a conflicting edit. Only the successful reply can trigger tools.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if cancel.load(Ordering::Acquire) || history::changed(&tx, agent, cursor)? {
        return Err("Context recovery interrupted; original context retained.".into());
    }
    emit(
        &tx,
        agent,
        "context",
        "",
        Some(&json!({"op":"drop","ids":ids,"reason":"context_length_exceeded"})),
    )?;
    tx.commit()?;
    Ok(answer)
}

#[derive(Clone, Copy, PartialEq)]
enum Drain {
    Notifications,
    Steers,
    DuringWait,
    AfterTools,
}

fn automatic_wake(key: &str) -> bool {
    matches!(
        key.split_once(':'),
        Some((
            "job" | "finish" | "cron" | "killed" | "cockpit" | "request",
            _
        ))
    )
}

struct TurnInputs {
    maintenance: bool,
    wake: bool,
    notification: bool,
    // One reminder per unanswered batch, even if the check itself runs tools.
    check_direct: bool,
}

// An update can interrupt an answer. Its resume notice is not the user's
// request, so look for one that still has no published reply.
fn unanswered(db: &Connection, agent: &str, notice: i64) -> Result<bool> {
    let asked: Option<i64> = db.query_row(
        "SELECT max(e.seq) FROM events e JOIN inbox i ON i.seq=e.seq
         WHERE e.agent=?1 AND e.kind='user' AND e.seq<?2 AND i.state<>'pending'
           AND json_extract(e.data,'$.sender') IS NULL AND json_extract(e.data,'$.compact') IS NULL",
        (agent, notice),
        |r| r.get(0),
    )?;
    let Some(asked) = asked else {
        return Ok(false);
    };
    Ok(!db
        .prepare(
            "SELECT 1 FROM events WHERE agent=? AND seq>? AND kind='assistant'
             AND json_extract(data,'$.reply_phase')='reply'",
        )?
        .exists((agent, asked))?)
}

fn drain(db: &mut Connection, agent: &str, when: Drain, turn: &mut TurnInputs) -> Result<usize> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Reserve queued inputs for the next working inference, not private preparation.
    if tx
        .prepare_cached("SELECT 1 FROM model_handoffs WHERE agent=?")?
        .exists([agent])?
    {
        return Ok(0);
    }
    let inputs = tx
        .prepare_cached(
            "SELECT i.seq, json_extract(e.data,'$.sender') IS NULL, e.time, coalesce(e.key,'')
         FROM inbox i JOIN events e ON e.seq=i.seq
         WHERE i.agent=?1 AND i.state='pending' AND (
             (i.mode='steer' AND ?2) OR
             (i.mode='queue' AND json_extract(e.data,'$.compact') IS NULL
              AND (?3 OR (?4 AND json_extract(e.data,'$.sender') IS NOT NULL)))
         ) ORDER BY i.seq",
        )?
        .query_map(
            (
                agent,
                when != Drain::Notifications,
                when == Drain::AfterTools,
                when != Drain::Steers,
            ),
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, i64>(2)?,
                    automatic_wake(r.get_ref(3)?.as_str()?),
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for &(seq, human, sent, wake) in &inputs {
        tx.prepare_cached("UPDATE inbox SET state='done' WHERE seq=?")?
            .execute([seq])?;
        emit(
            &tx,
            agent,
            "delivery",
            "",
            Some(&json!({"seq":seq,"sent":sent})),
        )?;
        turn.maintenance = false;
        turn.wake |= wake;
        turn.notification |= !human;
        turn.check_direct |= human;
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
    let mut db = db()?;
    let mut history = History::new(&db, agent)?;
    let mut acp = provider::acp_profile(&history.model).is_some();
    let mut req = json!({"agent":agent,"model":history.model});
    let mut automatic: Option<(Value, &str)> = None;
    let mut turn_cost = Some(0.);
    let mut levels = if acp {
        None
    } else {
        crate::catalog::thinking(&db, &history.model)?
    };
    let (soft, started, mut turn, resumed) = db.query_row(
        "SELECT json_extract(data,'$.compact') IS 'soft',json_extract(data,'$.compact') IS 'maintenance',time,
            json_extract(data,'$.mode')='queue' AND (json_extract(data,'$.compact') IS NULL OR json_extract(data,'$.compact')='maintenance')
         AND json_extract(data,'$.sender') IS NOT NULL,
         json_extract(data,'$.sender') IS NULL AND json_extract(data,'$.compact') IS NULL,coalesce(key,''),
         coalesce(key GLOB 'update:*',0)
         FROM events WHERE seq=?",
        [seq],
        |r| Ok((
            r.get::<_, bool>(0)?,
            r.get::<_, i64>(2)?,
            TurnInputs {
                maintenance: r.get(1)?,
                notification: r.get(3)?,
                check_direct: r.get(4)?,
                wake: automatic_wake(r.get_ref(5)?.as_str()?),
            },
            r.get::<_, bool>(6)?,
        )),
    )?;
    if resumed {
        turn.notification = true;
        turn.check_direct = unanswered(&db, agent, seq)?;
    }
    emit(
        &db,
        agent,
        "delivery",
        "",
        Some(&json!({"seq":seq,"model":history.model,"sent":started})),
    )?;
    title::start(&db, agent, seq);
    req["tools"] = Value::Array(vec![bash::schema(true)]);
    let mut fresh = 1;
    let mut notices = 0;
    let mut told = None;
    let mut checking: Option<String> = None;
    let mut worked = false;
    let mut checked_job = 0_i64;
    let mut checked_work = false;
    if turn.notification {
        fresh += drain(&mut db, agent, Drain::Notifications, &mut turn)?;
    }
    if acp && !soft {
        fresh += drain(&mut db, agent, Drain::Steers, &mut turn)?;
    }
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("interrupted".into());
        }
        let (effort, cwd, resolved, parent, switching, changed) = db
            .prepare_cached(
                "SELECT a.effort,a.cwd,a.resolved_effort,p.id,
                 EXISTS(SELECT 1 FROM model_handoffs WHERE agent=?1),a.model<>?2
                 FROM agents a LEFT JOIN agents p ON p.id=a.parent AND p.state NOT IN ('killing','killed')
                 WHERE a.id=?1",
            )?
            .query_row((agent, &history.model), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })?;
        if switching && !tools.idle() {
            tools.collect(&db, true)?;
            continue;
        }
        if switching {
            crate::daemon::handoff::advance(&mut db, agent)?;
            let delivered = drain(&mut db, agent, Drain::AfterTools, &mut turn)?;
            if delivered != 0 {
                checking = None;
                checked_work = false;
                fresh += delivered;
            }
            continue;
        }
        if tools.idle() && changed {
            history = History::new(&db, agent)?;
            req["model"] = history.model.clone().into();
            req.as_object_mut().unwrap().remove("display_file");
            acp = provider::acp_profile(&history.model).is_some();
            levels = if acp {
                None
            } else {
                crate::catalog::thinking(&db, &history.model)?
            };
            automatic = None;
        }
        let dir = crate::workdir::ensure(&cwd);
        if let Some(notice) = &dir.notice
            && dir.notice != told
        {
            emit(&db, agent, "notice", notice, None)?;
            notices += 1;
        }
        told = dir.notice;
        if req["cwd"] != dir.path {
            req["cwd"] = dir.path.into();
            history.prompt = None;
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
        history.meter.begin_turn(fresh != 0);
        let updated = prompt::prepare(&mut db, agent, parent.as_deref(), &mut history, &mut req)?;
        req["stop_check"] = checking.as_deref().into();
        req["new_messages"] = (fresh
            + std::mem::take(&mut notices)
            + usize::from(updated)
            + usize::from(checking.is_some()))
        .into();
        let display = if acp {
            let file = DisplayFile::new()?;
            req["display_file"] = json!(file.path);
            Some(file)
        } else {
            None
        };
        let response = infer_with_recovery(
            &mut db,
            agent,
            &mut req,
            acp,
            &mut history,
            cancel,
            &mut turn_cost,
        );
        if let Some(display) = display {
            display.collect(&db, agent, &mut Vec::new())?;
        }
        let mut assistant = response?;
        let answered = assistant["calls"].as_array().is_none_or(Vec::is_empty);
        let observed = assistant["usage"]["observed_tool_ms"].is_object();
        worked |= !answered || observed;
        let body = assistant["content"].take();
        let data = assistant
            .as_object_mut()
            .ok_or("provider did not return a message")?;
        data.remove("role");
        data.remove("content");
        data.insert("model".into(), history.model.as_str().into());
        let published = reply::publish(
            &db,
            agent,
            body.as_str().unwrap_or_default(),
            &mut assistant,
            turn.notification && parent.is_none(),
        )?;
        turn.check_direct &= !published.replied;
        if let Some(group) = published.group
            && !answered
        {
            history.refresh(&db, agent, false)?;
            tools.execute(
                &db,
                assistant["calls"].as_array_mut().unwrap(),
                group,
                &history,
            )?;
        }
        let completed = tools.collect(&db, answered)?;
        let when = if !tools.idle() {
            Drain::DuringWait
        } else if answered {
            Drain::Steers
        } else {
            Drain::AfterTools
        };
        fresh = drain(&mut db, agent, when, &mut turn)?;
        if answered && !completed && fresh == 0 && tools.idle() {
            if assistant["refused"] == true
                || turn.maintenance
                || (checking.is_some() && !observed)
            {
                return Ok(());
            }
            let check_wake = turn.wake && parent.is_none() && !checked_work;
            let no_wake = (worked || check_wake) && !db.prepare_cached(&format!(
                "SELECT 1 FROM agents a WHERE a.id=?1 AND ({EVENT_WAKE} OR EXISTS(
                    SELECT 1 FROM automations WHERE target=a.id AND enabled=1 AND next IS NOT NULL))"
            ))?.exists([agent])?;
            let job = if worked {
                db.prepare_cached(
                    "SELECT coalesce(max(rowid),0) FROM jobs WHERE creator=? AND created>=?
                     AND detached=1 AND pty=0 AND rowid>?",
                )?
                .query_row((agent, started, checked_job), |r| r.get::<_, i64>(0))?
            } else {
                0
            };
            let direct =
                (parent.is_some() || turn.notification) && std::mem::take(&mut turn.check_direct);
            let check = if job != 0 {
                checked_job = job;
                JOB_CHECK
            } else if assistant["quiet"] == true && worked && !checked_work {
                SILENT_CHECK
            } else {
                // A visible update can mask unfinished work, especially after
                // the last wake expired. Check once even with nothing pending.
                if !direct
                    && assistant["explicit_stop"] == true
                    && (checked_work || (!worked && !no_wake))
                {
                    return Ok(());
                }
                // A separate stop cannot publish the previous message. Mixed
                // messages may already have published a reply before progress.
                if assistant["reply_phase"] == "progress"
                    && assistant["quiet"] != true
                    && assistant["source_text"].is_null()
                {
                    if direct {
                        ""
                    } else if turn.notification && parent.is_none() {
                        "Your last message was temporary progress, not a reply. Send only a new result or decision the user needs in <reply>; otherwise stay silent. "
                    } else {
                        PROGRESS_CHECK
                    }
                } else {
                    ""
                }
            };
            let mut prefix = String::new();
            if direct {
                prefix.push_str(if parent.is_some() {
                    DIRECT_CHECK
                } else {
                    "No reply was published for the user’s request. Answer it between <reply> and </reply> on separate lines. For status, say what works, what is missing and any decision needed. Keep internal coordination private. "
                });
            }
            prefix.push_str(check);
            if no_wake {
                prefix.push_str(NO_WAKE_CHECK);
            }
            checking = Some(prefix);
            checked_work |= assistant["quiet"] == true || assistant["explicit_stop"] == true;
            worked = false;
        } else {
            if fresh > 0 {
                checked_work = false;
            }
            checking = None;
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
    req["system"] = format!("{}\nSoft compaction. Input: historical conversation. Output: plain-text handoff summary only. Advisory priority: continuity of goals, constraints, decisions, open work, key evidence and paths.", history.meter.model_context()).into();
    req["tools"] = json!([]);
    prefix.push(json!({"role":"user","content":"Requested summary: preceding history."}));
    req["messages"] = Value::Array(prefix);
    let mut metered = Value::Null;
    let answer = provider::turn(db, &req, None, cancel, &mut |kind, _, data| {
        if kind == "usage" {
            metered = data.cloned().unwrap_or_default();
        }
        if kind == "tool_call" {
            return Err("Expected a text summary".into());
        }
        Ok(())
    });
    // Record before validation/commit: even a discarded summary can be billed.
    crate::costs::auxiliary(db, "compaction", &history.model, &metered, answer.is_err());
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
    if cancel.load(Ordering::Acquire) || history::changed(&tx, agent, history.cursor)? {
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
        return Err("ply shell JSON|-".into());
    };
    if matches!(json.as_str(), "help" | "-h" | "--help") {
        return Ok(bash::schema(false));
    }
    let args: Value = if json == "-" {
        serde_json::from_reader(io::stdin().lock())?
    } else {
        serde_json::from_str(json)?
    };
    let db = db()?;
    let agent = env::var("PLY_AGENT")?;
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
        handoff: None,
    };
    let started = Instant::now();
    let mut result = batch.run(&args, &mut media, None)?;
    result["tool_ms"] = json!(started.elapsed().as_millis());
    if !media.is_empty() {
        result["media"] = Value::Array(media);
    }
    Ok(result)
}
