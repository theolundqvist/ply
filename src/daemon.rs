use crate::*;
pub(crate) mod activity;
mod compaction;
pub(crate) mod handoff;
mod preferences;
mod push;
use rusqlite::TransactionBehavior;
use std::{
    collections::HashMap,
    os::unix::{fs::PermissionsExt, net::UnixListener},
    sync::{
        Arc, Condvar, Mutex, OnceLock, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Instant,
};

struct Turn {
    cancel: Arc<AtomicBool>,
    cleanup: bool,
    preparation: Option<Arc<AtomicBool>>,
    warm_handoff: Option<i64>,
    background: HashMap<String, i64>,
    parked: bool,
}
impl Turn {
    fn stop(&self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(preparation) = &self.preparation {
            preparation.store(true, Ordering::Release);
        }
    }
}
#[derive(Default)]
struct Workers {
    turns: HashMap<String, Turn>,
    drain_until: Option<Instant>,
}
impl Workers {
    fn draining(&self) -> bool {
        self.drain_until.is_some_and(|until| Instant::now() < until)
    }
}
static ACTIVE: LazyLock<Mutex<Workers>> = LazyLock::new(Default::default);

// Refreshed by the updater while it waits. Losing SSH or failing an install
// must not strand workers or prevent new messages from being scheduled.
fn prepare_update() -> Value {
    let mut active = ACTIVE.lock().unwrap();
    active.drain_until = Some(Instant::now() + Duration::from_secs(10));
    let busy = active.turns.values().filter(|turn| !turn.parked).count();
    json!({"busy":busy, "parked":active.turns.len()-busy})
}

pub(crate) fn draining() -> bool {
    ACTIVE.lock().unwrap().draining()
}

pub(crate) fn update_checkpoint(agent: &str) -> Result<()> {
    loop {
        let mut active = ACTIVE.lock().unwrap();
        let draining = active.draining();
        let turn = active.turns.get_mut(agent).expect("registered turn");
        if turn.cancel.load(Ordering::Acquire) {
            return Err("interrupted".into());
        }
        turn.parked = draining;
        if !draining {
            return Ok(());
        }
        drop(active);
        thread::sleep(Duration::from_millis(100));
    }
}
static CHANGE: Condvar = Condvar::new();
static REVISION: Mutex<u64> = Mutex::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static FAILURE: OnceLock<String> = OnceLock::new();
static WORK: AtomicU64 = AtomicU64::new(1);
extern "C" fn shutdown(_: i32) {
    STOP.store(true, Ordering::Relaxed)
}
fn fail(reason: String) {
    let _ = FAILURE.set(reason);
    STOP.store(true, Ordering::Release);
    wake();
}

// Wait at SQLite's lock boundary, never by replaying requests or tool calls.
pub(crate) fn wait_for_writer(attempt: i32) -> bool {
    if attempt == 500 {
        eprintln!("Waiting for the sessions database writer");
    }
    if attempt >= 125 && STOP.load(Ordering::Acquire) {
        return false;
    }
    thread::sleep(Duration::from_millis((attempt as u64 + 1).min(10)));
    true
}

pub fn wake() {
    *REVISION.lock().unwrap() += 1;
    CHANGE.notify_all();
}
pub(crate) fn work_version() -> u64 {
    WORK.load(Ordering::Acquire)
}
pub fn dispatch() {
    WORK.fetch_add(1, Ordering::Release);
    wake();
}
pub(crate) fn cancel_cleanup(id: &str) {
    if let Some(turn) = ACTIVE.lock().unwrap().turns.get(id)
        && turn.cleanup
    {
        turn.stop();
    }
}
pub fn cancel(id: &str) {
    if let Some(turn) = ACTIVE.lock().unwrap().turns.get(id) {
        turn.stop();
    }
}
fn changed(rev: u64, duration: Duration) {
    drop(
        CHANGE
            .wait_timeout_while(REVISION.lock().unwrap(), duration, |n| {
                *n == rev && !STOP.load(Ordering::Relaxed)
            })
            .unwrap(),
    );
}
fn finish(c: &mut Connection, agent: &str, seq: i64, state: &str, detail: &str) -> Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // A restart must not turn a maintenance-only wake into a request to resume the user's work.
    let maintenance = state=="interrupted" && tx.prepare_cached(
        "SELECT 1 FROM events WHERE seq=?1 AND json_extract(data,'$.compact')='maintenance'
         AND NOT EXISTS(SELECT 1 FROM events WHERE agent=?2 AND seq>?1 AND kind='delivery' AND json_extract(data,'$.seq')<>?1)"
    )?.exists((seq,agent))?;
    let delivery = if state == "idle" { "done" } else { state };
    let claimed = tx.execute(
        "UPDATE inbox SET state=? WHERE seq=? AND state='running'",
        (delivery, seq),
    )?;
    let final_state = if maintenance { "idle" } else { state };
    let running = tx.execute("UPDATE agents SET state=?,updated=?,attention=max(attention,?) WHERE id=? AND state='running'",params![final_state,now(),final_state!="idle",agent])?;
    // A user stop or explicit interrupt wins even if it races the restart.
    let stopped = tx.execute("DELETE FROM settings WHERE key='stop:' || ?", [seq])? != 0;
    let end = emit(
        &tx,
        agent,
        if state == "error" { "error" } else { "end" },
        detail,
        Some(&json!({"seq":seq,"state":state,"stopped":stopped})),
    )?;
    if maintenance {
        tx.commit()?;
        return Ok(());
    }
    if state == "idle" && !stopped && claimed == 1 && running == 1 {
        compaction::arm(&tx, agent, seq, end)?;
        if let Err(e) = push::queue(&tx, agent, seq, end) {
            eprintln!("Queueing iOS notification: {e}");
        }
    }
    if state == "interrupted"
        && !stopped
        && claimed == 1
        && running == 1
        && tx.execute(
            "INSERT OR REPLACE INTO settings(key,value)
         SELECT 'restart:'||id,?2 FROM agents WHERE id=?1 AND state='interrupted'
         AND (parent IS NOT NULL OR EXISTS (SELECT 1 FROM settings WHERE key='update_after'))",
            (agent, end),
        )? != 0
    {
        tx.commit()?;
        return Ok(());
    }
    let mut s =
        tx.prepare("DELETE FROM subscriptions WHERE target=? AND after_seq<? RETURNING owner")?;
    let mut owners = s
        .query_map((agent, end), |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(s);
    let (title, parent): (String, Option<String>) = tx.query_row(
        "SELECT a.title,p.id FROM agents a LEFT JOIN agents p
         ON p.id=a.parent AND p.state NOT IN ('killing','killed')
         AND a.state NOT IN ('killing','killed') WHERE a.id=?",
        [agent],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if let Some(parent) = &parent {
        owners.retain(|owner| owner != parent);
    }
    if parent.is_some() || !owners.is_empty() {
        let address = agents::address(&tx, agent)?;
        let notice =
            format!("{title} ({address}) finished: {state}. Read with ply agent logs {address}");
        for owner in owners {
            enqueue(
                &tx,
                &owner,
                &notice,
                "queue",
                &format!("finish:{end}:{owner}"),
                Some(agent),
            )?;
        }
        if let Some(parent) = parent {
            let mut message = notice;
            if state == "idle" {
                // A queued request can predate the previous run's final response.
                let reply: Option<String> = tx.query_row(
                    "WITH start AS (SELECT seq FROM events WHERE agent=?1 AND kind='delivery'
                         AND seq>?2 AND json_extract(data,'$.seq')=?2 ORDER BY seq LIMIT 1),
                     final AS (SELECT body FROM events WHERE agent=?1 AND kind='assistant'
                         AND seq>(SELECT seq FROM start) AND json_extract(data,'$.handoff') IS NULL
                         AND json_extract(data,'$.reply_phase')='reply' AND body<>'' ORDER BY seq DESC LIMIT 1)
                     SELECT body FROM final WHERE NOT EXISTS (
                         SELECT 1 FROM events WHERE agent=?3 AND kind='user' AND seq>(SELECT seq FROM start)
                         AND json_extract(data,'$.sender')=?1 AND body=final.body)",
                    (agent, seq, &parent), |r| r.get(0),
                ).optional()?;
                if let Some(text) = reply {
                    message.push('\n');
                    message.push_str(&text);
                }
            } else if !detail.is_empty() {
                message.push('\n');
                message.push_str(detail);
            }
            enqueue(
                &tx,
                &parent,
                &message,
                "queue",
                &format!("finish:{end}:{parent}"),
                Some(agent),
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}
fn run_turn(agent: String, seq: i64, cancel: Arc<AtomicBool>) {
    let result = std::panic::catch_unwind(|| runtime::run(&agent, seq, &cancel))
        .unwrap_or_else(|_| Err("agent turn panicked".into()));
    let (state, detail) = if cancel.load(Ordering::Acquire) {
        ("interrupted", "Stopped".into())
    } else {
        match result {
            Ok(()) => ("idle", String::new()),
            Err(e) => ("error", e.to_string()),
        }
    };
    if let Err(e) = db().and_then(|mut c| finish(&mut c, &agent, seq, state, &detail)) {
        fail(format!("finalizing {agent}: {e}"));
    }
    ACTIVE.lock().unwrap().turns.remove(&agent);
    dispatch();
}
// Cooperate with an upgraded local bridge through the existing socket, not
// stored PIDs or signals. Keep the idle check atomic with turn registration.
static REQUESTS: RwLock<()> = RwLock::new(());

pub(crate) fn retire_if_idle() -> bool {
    let Ok(_exclusive) = REQUESTS.try_write() else {
        return false;
    };
    let active = ACTIVE.lock().unwrap();
    if !active.turns.is_empty() {
        return false;
    }
    STOP.store(true, Ordering::Release);
    wake();
    true
}

fn register(
    tx: rusqlite::Transaction<'_>,
    agent: &str,
    cleanup: bool,
) -> Result<Option<Arc<AtomicBool>>> {
    let mut active = ACTIVE.lock().unwrap();
    if STOP.load(Ordering::Acquire) || active.draining() {
        return Ok(None);
    }
    tx.commit()?;
    let cancel = Arc::new(AtomicBool::new(false));
    active.turns.insert(
        agent.to_owned(),
        Turn {
            cancel: cancel.clone(),
            cleanup,
            preparation: None,
            warm_handoff: None,
            background: HashMap::new(),
            parked: false,
        },
    );
    Ok(Some(cancel))
}

fn start_pending(c: &mut Connection) -> Result<()> {
    if ACTIVE.lock().unwrap().draining() {
        return Ok(());
    }
    let mut stmt = c.prepare_cached(
        "SELECT agent FROM (
             SELECT i.agent,min(i.seq) seq FROM inbox i JOIN agents a ON a.id=i.agent
             WHERE i.state='pending' AND a.state NOT IN ('running','killed','killing') GROUP BY i.agent
             UNION ALL SELECT agent,NULL FROM model_handoffs
         ) ORDER BY seq",
    )?;
    let mut agents = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let mut wakes =
        c.prepare_cached("SELECT agent FROM context_wakes WHERE due<=? ORDER BY due")?;
    for id in wakes.query_map([now()], |row| row.get::<_, String>(0))? {
        agents.push(id?);
    }
    drop(wakes);
    for agent in agents {
        if STOP.load(Ordering::Relaxed) {
            break;
        }
        if ACTIVE.lock().unwrap().turns.contains_key(&agent) {
            continue;
        }
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // A switch can arrive after the scan. Claim it before inbox work or pane placement.
        let pending = tx
            .prepare_cached("SELECT seq,target FROM model_handoffs WHERE agent=?")?
            .query_row([&agent], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((seq, target)) = pending {
            if let Some(cancel) = register(tx, &agent, false)? {
                handoff::start(c, agent, seq, target, cancel)?;
            }
            continue;
        }
        let seq=tx.query_row("SELECT seq FROM inbox WHERE agent=? AND state='pending' ORDER BY (mode='interrupt') DESC,(mode='steer') DESC,seq LIMIT 1",[&agent],|r|r.get::<_,i64>(0)).optional()?;
        let Some(seq) = seq else {
            compaction::start(tx, agent)?;
            continue;
        };
        tx.execute("DELETE FROM context_wakes WHERE agent=?", [&agent])?;
        if !lifetime::ready(&tx, &agent)? {
            tx.commit()?;
            continue;
        }
        if tx.execute("UPDATE agents SET state='running',resolved_effort=NULL,updated=? WHERE id=? AND state NOT IN ('running','killed','killing')",(now(),&agent))?==0{continue}
        tx.execute("UPDATE inbox SET state='running' WHERE seq=?", [seq])?;
        let Some(cancel) = register(tx, &agent, false)? else {
            continue;
        };
        let name = agent.clone();
        if let Err(e) = thread::Builder::new()
            .name(format!("turn-{seq}"))
            .spawn(move || run_turn(name, seq, cancel))
        {
            ACTIVE.lock().unwrap().turns.remove(&agent);
            finish(c, &agent, seq, "error", &e.to_string())?;
        }
    }
    Ok(())
}
fn recover(c: &mut Connection) -> Result<()> {
    let mut stmt = c.prepare("SELECT agent,seq FROM inbox WHERE state='running'")?;
    let interrupted = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (agent, seq) in interrupted {
        // If killed between claiming the inbox item and delivering it, resume
        // the original input, not a continuation with no user request in context.
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("UPDATE inbox SET state='pending' WHERE seq=?1
            AND (EXISTS (SELECT 1 FROM settings WHERE key='update_after')
                 OR EXISTS (SELECT 1 FROM agents WHERE id=?2 AND parent IS NOT NULL))
            AND NOT EXISTS (SELECT 1 FROM settings WHERE key='stop:' || ?1)
            AND NOT EXISTS (SELECT 1 FROM events WHERE seq=?1 AND json_extract(data,'$.compact')='maintenance')
            AND EXISTS (SELECT 1 FROM agents WHERE id=?2 AND state='running')
            AND NOT EXISTS (SELECT 1 FROM events WHERE agent=?2 AND seq>?1 AND kind='delivery' AND json_extract(data,'$.seq')=?1)", (seq,&agent))? != 0 {
            tx.execute("UPDATE agents SET state='idle' WHERE id=?", [&agent])?;
            tx.commit()?;
            continue;
        }
        drop(tx);
        finish(
            c,
            &agent,
            seq,
            "interrupted",
            "Daemon stopped mid-turn. Check command effects before continuing.",
        )?;
    }
    jobs::recover(c)?;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Restart incomplete preparations on the outgoing model, never publish partial edits.
    tx.execute("DELETE FROM handoff_edits", [])?;
    tx.execute("DELETE FROM idle_edits", [])?;
    tx.execute("UPDATE agents SET state='killed' WHERE id IN (SELECT agent FROM import_moves WHERE acked=1)
        AND parent IS NOT NULL AND state='idle'
        AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=agents.id)
        AND NOT EXISTS(SELECT 1 FROM import_continuations WHERE agent=agents.id)
        AND NOT EXISTS(SELECT 1 FROM settings WHERE key='closed_imports')",[])?;
    tx.execute(
        "INSERT OR IGNORE INTO settings VALUES('closed_imports','1')",
        [],
    )?;
    {
        // The retiring daemon may predate exact restart receipts.
        let mut stmt = tx.prepare(
            "SELECT a.id,e.seq FROM settings s JOIN agents a ON a.id=substr(s.key,9)
             JOIN events e ON e.seq=CAST(s.value AS INTEGER) AND e.agent=a.id
             WHERE s.key GLOB 'restart:*' AND a.state='interrupted'
               AND NOT EXISTS (SELECT 1 FROM inbox WHERE agent=a.id AND state='pending' AND mode='interrupt')
             UNION
             SELECT e.agent,e.seq FROM settings s JOIN events e ON e.seq>CAST(s.value AS INTEGER)
             JOIN agents a ON a.id=e.agent JOIN inbox i ON i.seq=json_extract(e.data,'$.seq') AND i.agent=a.id
             WHERE s.key='update_after' AND e.kind='end' AND a.state='interrupted'
               AND i.state='interrupted' AND json_extract(e.data,'$.state')='interrupted'
               AND json_extract(e.data,'$.stopped')=0
               AND NOT EXISTS (SELECT 1 FROM events n WHERE n.agent=e.agent AND n.kind='end' AND n.seq>e.seq)
               AND NOT EXISTS (SELECT 1 FROM inbox WHERE agent=e.agent AND state='pending' AND mode='interrupt')"
        )?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (id, seq) = row?;
            enqueue(
                &tx,
                &id,
                "The server updated during your turn. Continue from the latest user instructions. Check what finished before repeating any interrupted action.",
                "steer",
                &format!("update:{seq}"),
                Some("server"),
            )?;
        }
    }
    tx.execute(
        "DELETE FROM settings WHERE key='update_after' OR key GLOB 'restart:*'",
        [],
    )?;
    tx.commit()?;
    // Drop the read snapshot before stop_owned writes via another connection.
    let killing = c
        .prepare("SELECT id FROM agents WHERE state='killing'")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    agents::finish_kill(c, &killing)?;
    Ok(())
}
pub fn reply(result: Result<Value>) -> Value {
    let mut map = serde_json::Map::new();
    match result {
        Ok(v) => map.insert("ok".into(), v),
        Err(e) => map.insert("error".into(), e.to_string().into()),
    };
    Value::Object(map)
}
fn request(
    c: &mut Connection,
    client: &mut desktop::Client,
    mut q: Value,
    socket: &UnixStream,
) -> Result<Value> {
    let args: Vec<String> = if q["args"].is_null() {
        vec![]
    } else {
        serde_json::from_value(q["args"].take())?
    };
    match q["op"].as_str() {
        Some("prepare-update") => Ok(prepare_update()),
        Some("local-daemon") => local::status(&q),
        Some("hello") => {
            let mut info = json!({"protocol":1,"version":env!("CARGO_PKG_VERSION"),"preferred_context":runtime::preferred_context(c)?,"hard_context":runtime::hard_context(c)?,"jev_status":states::enabled(c),"cwd":user_home()?,"models":agents::handle(c,&json!({"op":"models"}),&[],socket)?});
            #[cfg(feature = "plugins")]
            if q["plugins"] == true {
                info["plugins"] = json!(crate::plugins::installed());
            }
            if q["preferences"] == true {
                info["preferences"] = preferences::load(c)?;
            }
            Ok(info)
        }
        Some("notify") => {
            let text = match args.as_slice() {
                [] => None,
                [text] if !text.starts_with('-') => Some(text.as_str()),
                _ => return Err(crate::commands::NOTIFY_HELP.into()),
            };
            push::ping(
                c,
                q["caller"]
                    .as_str()
                    .ok_or("ply ui notify requires a running agent")?,
                now(),
                text,
            )
        }
        Some("desktop-ping") => {
            let id = q["id"].as_i64().ok_or("Missing ping ID")?;
            let sql = match q["action"].as_str() {
                Some("read") => "UPDATE ping_inbox SET seen=1 WHERE id=?",
                Some("delete") => "DELETE FROM ping_inbox WHERE id=?",
                _ => return Err("Expected read or delete".into()),
            };
            c.execute(sql, [id])?;
            Ok(Value::Null)
        }
        Some("ios-notifications") => push::settings(c, &q),
        Some("desktop-instructions") => runtime::prompt::desktop(c, &q),
        Some("desktop-preferences") => preferences::save(c, q),
        Some("jev-status") => {
            let enabled = q["enabled"].as_bool().ok_or("Expected enabled")?;
            c.execute(
                "INSERT OR REPLACE INTO settings VALUES('jev_status',?)",
                [if enabled { "1" } else { "0" }],
            )?;
            Ok(enabled.into())
        }
        Some(op @ ("preferred-context" | "hard-context")) => {
            let value = q["thousands"]
                .as_u64()
                .filter(|n| (1..=65535).contains(n))
                .ok_or("Expected a positive context preference in thousands of tokens")?;
            c.execute(
                "INSERT OR REPLACE INTO settings VALUES(?,?)",
                (
                    if op == "hard-context" {
                        "hard_context"
                    } else {
                        "preferred_context"
                    },
                    value.to_string(),
                ),
            )?;
            Ok(value.into())
        }
        Some("agent-panes") => lifetime::sync(c, &q["opened"]),
        Some(op @ ("close-chat" | "undo-close-chat")) => {
            let agent = q["agent"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("expected session ID")?;
            let token = q["token"]
                .as_str()
                .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or("invalid close token")?;
            let agent = agents::resolve(c, agent)?;
            let tx = c.transaction()?;
            let reply = if op == "close-chat" {
                panes::close_chat(&tx, &agent, token)?
            } else {
                panes::reopen_chat(&tx, &agent, Some(token))?
            };
            tx.commit()?;
            dispatch();
            Ok(reply)
        }
        Some("rename-tab") => panes::rename_tab(c, &q),
        Some("workspace") => {
            if let Some(state) = q.get("state") {
                let text = state.as_str().ok_or("expected workspace snapshot")?;
                let tx = c.transaction()?;
                tx.execute("INSERT INTO workspace VALUES(1,?) ON CONFLICT(id) DO UPDATE SET state=excluded.state",[text])?;
                // A crash before saving must replay the requests on the next desktop.
                if let Some(seq) = q["placement_ack"].as_i64() {
                    client.panes.acknowledge(&tx, &q, seq)?;
                }
                tx.commit()?;
                return Ok(Value::Bool(true));
            }
            panes::workspace(c, q["mobile"] == true)
        }
        #[cfg(feature = "plugins")]
        Some("plugin") => crate::plugins::place(c, &q, &args),
        #[cfg(feature = "plugins")]
        Some("plugin-catalog") => crate::plugins::catalog(&q["previews"]),
        #[cfg(feature = "plugins")]
        Some("plugin-render") => crate::plugins::render(q),
        Some("file-read") => media::read_text(&q),
        Some("prompts") => media::prompts(),
        Some("file-request") => file_requests::create(c, &q, &args),
        Some("file-requests") => file_requests::list(c),
        Some("file-fill") => file_requests::fill(c, &q),
        Some("file-decline") => file_requests::decline(c, &q),
        Some("file-cancel") => file_requests::cancel(c, &args),
        Some("dashboard-read") => desktop::dashboard::read(&q),
        Some("filter" | "filters") => crate::filters::run(&args),
        Some("project" | "projects") => crate::projects::run(c, &q, &args),
        Some("view") => crate::commands::view(c, q["caller"].as_str(), &args),
        Some("reply-read") => {
            let caller = q["caller"]
                .as_str()
                .ok_or("Run this command from a Ply agent")?;
            desktop::revisions::read(c, &agents::resolve(c, caller)?, &args)
        }
        Some("revision-history") => desktop::revisions::history(c, &q),
        Some("ui") => crate::commands::run(c, q["caller"].as_str(), &args),
        Some("analytics") if args.first().is_some_and(|s| s == "--top") => {
            desktop::analytics::ranking::report(c, &args[1..], now())
        }
        Some(op @ ("usage" | "analytics")) => {
            let target = match args.as_slice() {
                [] => q["caller"]
                    .as_str()
                    .ok_or_else(|| format!("usage: ply agent {op} ID"))?,
                [id] => id,
                _ => return Err(format!("usage: ply agent {op} [ID]").into()),
            };
            let id = agents::resolve(c, target)?;
            if op == "analytics" {
                desktop::analytics::session(c, &id)
            } else {
                desktop::session_usage(c, &id)
            }
        }
        Some("command-result") => crate::commands::finish(&q),
        Some("desktop") => {
            let workspace = if q["mobile_workspace"] == true {
                let (layout, hash, opened) = panes::mobile(c)?;
                if q["mobile_children"] == true {
                    q["children"] = opened
                        .as_object()
                        .map(|m| {
                            m.keys()
                                .cloned()
                                .map(Value::String)
                                .collect::<Vec<_>>()
                                .into()
                        })
                        .unwrap_or_else(|| json!([]));
                }
                q["opened"] = opened;
                Some((layout, hash))
            } else {
                None
            };
            let mut snapshot = desktop::snapshot(c, &q, client)?;
            if let Some((layout, hash)) = workspace {
                if !hash.is_null() && q["workspace_hash"] == hash {
                    snapshot["workspace_unchanged"] = true.into();
                } else {
                    snapshot["workspace"] = layout;
                }
                snapshot["workspace_hash"] = hash;
            }
            if q["commands"] == true {
                push::activity(&q, &mut snapshot);
                if let Some(request) = crate::commands::claim() {
                    snapshot["command"] = request;
                }
            }
            Ok(snapshot)
        }
        Some("transcript") => desktop::transcript(c, &q),
        Some("session-prs") => crate::cockpit::session_prs(c, q["focused"].as_str()),
        Some("pull-requests") => crate::cockpit::inbox(),
        Some("pull-request") => crate::cockpit::review::pull_request(&q),
        Some("pull-request-action") => crate::cockpit::review::act(&q),
        Some("pull-request-diff") => crate::cockpit::review::diff(&q),
        Some("pull-request-people") => crate::cockpit::review::people(&q),
        Some("pull-request-media") => crate::cockpit::media::chunk(&q),
        Some("import") => import::request(c, &q),
        Some("services") => hub::services(&args).map_err(|_| "MCP discovery failed".into()),
        Some("catalog") => crate::catalog::discover(c),
        Some("refresh-usage") => {
            quota::refresh();
            Ok(Value::Null)
        }
        Some("costs") => crate::costs::report(crate::now(), true),
        Some("codex-credits") => quota::credits::toggle(c, &q),
        Some("quota-reset") => quota::spend_reset(c, &q),
        Some("quota") => {
            if let Some(after) = q["after"].as_i64()
                && !c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM quota_ticks WHERE time>? AND errors IS NOT NULL)",
                    [after],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Ok(Value::Null);
            }
            quota::report(c)
        }
        Some("account") => {
            let id = q["id"].as_str().ok_or("Select an account")?;
            let label = q["label"].as_str().map(str::trim);
            if label.is_some_and(|s| s.is_empty() || s.chars().any(char::is_control)) {
                return Err("Enter a non-empty account name".into());
            }
            let enabled = q["enabled"].as_bool();
            if c.execute("UPDATE quota_accounts SET enabled=coalesce(?,enabled),label=coalesce(?,label) WHERE id=?", (enabled,label,id))? == 0 {
                return Err("Account no longer available".into());
            }
            quota::report(c)
        }
        Some("sessions") => desktop::sessions(c, &q),
        Some("upload" | "media") => media::transfer(&q),
        Some("mcp") => hub::handle(&args),
        Some("job") => {
            if matches!(
                args.first().map(String::as_str),
                Some("attach" | "__supervise")
            ) || args.iter().any(|a| matches!(a.as_str(), "--follow" | "-f"))
            {
                return Err("interactive job commands require a terminal".into());
            }
            jobs::cli(&args)
        }
        Some("events") => {
            let cursor = q["cursor"].as_i64().unwrap_or_default();
            let agent = q["agent"].as_str();
            let rev = *REVISION.lock().unwrap();
            let read = || {
                if let Some(id) = agent {
                    agents::rows(
                        c,
                        "SELECT seq,agent,kind,body,time,data FROM events WHERE agent=? AND seq>? ORDER BY seq LIMIT 200",
                        (id, cursor),
                    )
                } else {
                    agents::rows(
                        c,
                        "SELECT seq,agent,kind,time FROM events WHERE seq>? ORDER BY seq LIMIT 500",
                        [cursor],
                    )
                }
            };
            let rows = read()?;
            if rows.as_array().is_some_and(Vec::is_empty) && q["wait"] == true {
                changed(rev, Duration::from_secs(20));
                read()
            } else {
                Ok(rows)
            }
        }
        _ => agents::handle(c, &q, &args, socket),
    }
}
fn connection(s: UnixStream) -> Result<()> {
    let mut c = db()?;
    let mut client = desktop::Client::default();
    let mut r = BufReader::new(&s);
    let mut line = String::new();
    let mut out = io::BufWriter::new(&s);
    while r.read_line(&mut line)? != 0 {
        let parsed = serde_json::from_str::<Value>(&line);
        // An upgrade must also wait for in-flight RPCs through the reply flush.
        let _request = (local::managed()
            && parsed.as_ref().is_ok_and(|q| q["op"] != "local-daemon"))
        .then(|| REQUESTS.read().unwrap());
        if _request.is_some() && STOP.load(Ordering::Acquire) {
            break;
        }
        let result = parsed.map_err(Into::into).and_then(|q| {
            let _timing = telemetry::Request::start(&q);
            // Waiting requests measure the event they wait for, not the server.
            let op = (q["wait"] != true).then(|| q["op"].as_str().map(str::to_owned));
            let start = Instant::now();
            let result = request(&mut c, &mut client, q, &s);
            if let Some(op) = op.flatten() {
                metrics::request(&op, start.elapsed());
            }
            result
        });
        serde_json::to_writer(&mut out, &reply(result))?;
        out.write_all(b"\n")?;
        out.flush()?;
        line.clear();
    }
    Ok(())
}
pub(crate) fn try_lock(name: &str) -> io::Result<Option<fs::File>> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(home().join(name))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub fn serve() -> Result<()> {
    if let Err(e) = crate::process_group::init() {
        eprintln!("Agent limits are off: {e}");
    }
    let mut c = db()?;
    let upgrade = !c
        .prepare("SELECT 1 FROM sqlite_schema WHERE name='idle_edits'")?
        .exists([])?;
    init_schema(&c)?;
    recover(&mut c)?;
    if upgrade {
        compaction::restore(&c)?;
    }
    let socket = home().join("server.sock");
    if socket.exists() {
        fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    // Install process-wide settings before creating any threads.
    unsafe {
        libc::signal(libc::SIGTERM, shutdown as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, shutdown as *const () as libc::sighandler_t);
    }
    quota::start();
    cockpit::start();
    push::start();
    thread::Builder::new()
        .name("requests".into())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(s) => {
                        if let Err(e) =
                            thread::Builder::new().name("client".into()).spawn(move || {
                                if let Err(e) = connection(s) {
                                    eprintln!("client: {e}")
                                }
                            })
                        {
                            eprintln!("accept: {e}")
                        }
                    }
                    Err(e) => {
                        fail(format!("listen: {e}"));
                        return;
                    }
                }
            }
        })?;
    let mut seen = 0;
    let mut check = std::time::Instant::now();
    let mut sweep = check;
    let mut next = 0;
    while !STOP.load(Ordering::Relaxed) {
        let rev = *REVISION.lock().unwrap();
        let pending = WORK.load(Ordering::Acquire);
        let due = now() >= next;
        let instant = Instant::now();
        if instant >= sweep {
            if let Err(e) = lifetime::close_idle_subagents(&mut c) {
                eprintln!("Closing idle subagents: {e}");
            }
            if let Err(e) = lifetime::sweep_processes(&c) {
                eprintln!("Stopping leftover processes: {e}");
            }
            sweep = instant + Duration::from_secs(60);
        }
        let tick = instant >= check;
        if tick {
            cockpit::tick(&c);
        }
        if due || tick || pending != seen {
            match lifetime::expire(&mut c)
                .and_then(|_| schedule::fire(&mut c))
                .and_then(|due| {
                    start_pending(&mut c)?;
                    Ok(due)
                }) {
                Ok(due) => next = due,
                Err(e) => {
                    fail(format!("scheduling turns: {e}"));
                    break;
                }
            }
            seen = pending;
            check = std::time::Instant::now() + Duration::from_secs(1);
        }
        changed(
            rev,
            Duration::from_millis(next.saturating_sub(now()).clamp(1, 500) as u64),
        );
    }
    fs::remove_file(socket)?;
    for turn in ACTIVE.lock().unwrap().turns.values() {
        turn.stop();
    }
    wake();
    hub::shutdown();
    while !ACTIVE.lock().unwrap().turns.is_empty() {
        let rev = *REVISION.lock().unwrap();
        changed(rev, Duration::from_millis(100));
        thread::sleep(Duration::from_millis(10));
    }
    if let Some(reason) = FAILURE.get() {
        return Err(reason.clone().into());
    }
    Ok(())
}
