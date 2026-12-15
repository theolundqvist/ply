use super::*;
use catalog::{Index, Item, provider};
use std::{
    sync::{LazyLock, Mutex},
    thread,
};

#[derive(Default)]
struct State {
    index: Option<Arc<Index>>,
    job: String,
    selection: Arc<[String]>,
    progress: String,
    errors: Vec<String>,
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);

pub(super) fn progress(message: String) {
    STATE.lock().unwrap().progress = message;
}
fn error(message: String) {
    let mut state = STATE.lock().unwrap();
    if state.errors.len() < 100 {
        state.errors.push(message);
    } else if state.errors.len() == 100 {
        state.errors.push("Additional errors omitted".into());
    }
}
pub(super) fn report(report: &mut Report) {
    for e in &report.errors[report.reported..] {
        omission(e);
    }
    report.reported = report.errors.len();
}
pub(super) fn errors(values: &Value) {
    for e in values.as_array().into_iter().flatten() {
        omission(e);
    }
}
fn omission(e: &Value) {
    let reason = if let Some(parent) = e["parent"].as_str() {
        format!("Unresolved parent {parent}")
    } else {
        text(e, "reason").into()
    };
    error(format!("{}: {reason}", text(e, "source")));
}

fn selection(req: &Value, key: &str) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for value in req[key].as_array().ok_or("Missing import selection")? {
        let id = value
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Invalid import selection")?;
        if !ids.iter().any(|k| k == id) {
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty() {
        return Err("Select at least one session or source".into());
    }
    Ok(ids)
}

const CONTINUE: &str = "Moved to Plywake, continue.";

fn paseo_id(key: &str) -> Option<&str> {
    key.strip_prefix("move:paseo:")?
        .split_once(':')
        .map(|(id, _)| id)
}

const PEERS: &str = "Identify the agents actively talking to you, including any active coordinator \
    and subagents. Verify recipients first. Tell each to stop messaging the old Paseo session \
    and use the Plywake command below for future updates, even if they stay in Paseo. \
    Use `paseo send --behavior queue --no-wait PEER_ID 'notice'` for Paseo peers or \
    `plywake agent send PEER_ID -- 'notice'` for Plywake peers. Do not broadcast, interrupt, \
    close sessions or change automation.";

pub(crate) fn handoff(
    db: &Connection,
    agent: &str,
    key: &str,
    body: &str,
) -> Result<Option<String>> {
    let Some(id) = paseo_id(key) else {
        return Ok(None);
    };
    if body != CONTINUE
        || !db
            .prepare("SELECT 1 FROM import_moves WHERE agent=? AND key=? AND acked=0")?
            .exists((agent, key))?
    {
        return Ok(None);
    }
    Ok(Some(format!(
        "You moved from Paseo {id} to Plywake. You now own the task. Plywake is asking the old \
         session to forward follow-ups and notify active collaborators. Check its report and \
         cover only missed contacts; do not duplicate notices or message the old session. \
         For any gaps: {PEERS} Reply address on this host: `plywake agent send {agent} -- 'message'`. \
         Report who was notified, any unreachable peers and routes still targeting Paseo. \
         Continue your existing task under the same approval limits."
    )))
}

// Only the first delivery runs this, never a replayed send, ack or transcript read.
pub(crate) fn notify_source(db: &Connection, agent: &str, seq: i64) -> Result<()> {
    let key: Option<String> = db
        .query_row(
            "SELECT m.key FROM import_moves m JOIN events e ON e.key=m.key AND e.agent=m.agent
         WHERE m.agent=? AND e.seq=? AND json_extract(e.data,'$.paseoHandoff')=1",
            (agent, seq),
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = key.as_deref().and_then(paseo_id) else {
        return Ok(());
    };
    let notice = format!(
        "Live handoff: this Paseo session {id} moved to Plywake {agent}. Do not resume the task \
         here. Forward any pending or future follow-ups to the new agent, preserving the sender \
         and context, and redirect each sender there. {PEERS} Use this command on this host: \
         `plywake agent send {agent} -- 'message'`. Send a brief handoff report there with \
         contacts notified, misses and any fixed routes still pointing here. Then stay idle \
         except to forward follow-ups."
    );
    if let Err(e) = paseo::notify(id, &notice) {
        eprintln!("Paseo handoff {id} -> {agent}: {e}");
        crate::emit(
            db,
            agent,
            "user",
            "Plywake could not confirm delivery to the old Paseo session. Forwarding is unconfirmed. \
             Tell the user, check for existing notices and redirect active collaborators yourself.",
            None,
        )?;
    }
    Ok(())
}

pub(crate) fn request(db: &Connection, req: &Value) -> Result<Value> {
    let action = text(req, "action");
    if action == "preview" {
        let index = STATE
            .lock()
            .unwrap()
            .index
            .clone()
            .ok_or("Scan sessions first")?;
        let item = index
            .items
            .get(text(req, "id"))
            .ok_or("Session no longer available")?;
        return preview(item, req);
    }
    if action == "ack" {
        let keys = selection(req, "ids")?;
        db.execute("UPDATE import_moves SET acked=1 WHERE key IN (SELECT value FROM json_each(?))
            AND EXISTS(SELECT 1 FROM events e WHERE e.key=import_moves.key AND e.agent=import_moves.agent
                AND e.kind='user' AND (e.body=? OR json_extract(e.data,'$.paseoHandoff')=1))",
            params![serde_json::to_string(&keys)?, CONTINUE])?;
    }
    let mut state = STATE.lock().unwrap();
    let job = match action {
        "status" if req["recover"] != true && state.index.is_none() => "scan",
        "status" | "ack" => "",
        "scan" | "history" | "move" => action,
        _ => return Err("Unknown import action".into()),
    };
    if !job.is_empty() && state.job.is_empty() {
        let ids = match job {
            "history" => {
                let selected = if req["sources"].is_null() {
                    SOURCES.iter().map(|s| s.to_string()).collect()
                } else {
                    selection(req, "sources")?
                };
                if selected.iter().any(|s| !SOURCES.contains(&s.as_str())) {
                    return Err("Unknown import source".into());
                }
                selected
            }
            "move" => {
                let ids = selection(req, "ids")?;
                let index = state.index.as_ref().ok_or("Scan sessions first")?;
                for id in &ids {
                    let item = index
                        .items
                        .get(id)
                        .ok_or("Session no longer available. Rescan first.")?;
                    if let Some(reason) = &item.blocked {
                        return Err(reason.clone().into());
                    }
                }
                ids
            }
            _ => Vec::new(),
        };
        let index = state.index.clone();
        let action = job.to_owned();
        state.job = action.clone();
        state.selection = ids.into();
        let ids = state.selection.clone();
        state.progress = match job {
            "scan" => "Scanning…",
            "move" => "Preparing sessions…",
            _ => "Reading history…",
        }
        .into();
        state.errors.clear();
        if let Err(e) = thread::Builder::new().name("import".into()).spawn(move || {
            let outcome = std::panic::catch_unwind(|| worker(&action, &ids, index.as_deref()));
            let mut state = STATE.lock().unwrap();
            match outcome {
                Ok(Ok((new, message))) => {
                    state.index = Some(Arc::new(new));
                    state.progress = message;
                }
                other => {
                    let reason = match other {
                        Ok(Err(e)) => e.to_string(),
                        _ => "Import worker stopped unexpectedly".into(),
                    };
                    state.errors.insert(0, reason);
                    state.progress = "Import stopped".into();
                    state.index.get_or_insert_with(Default::default);
                }
            }
            state.job.clear();
        }) {
            state.job.clear();
            return Err(e.into());
        }
    } else if matches!(job, "history" | "move") {
        let same = if job == "history" && req["sources"].is_null() {
            state
                .selection
                .iter()
                .map(String::as_str)
                .eq(SOURCES.iter().copied())
        } else {
            let ids = selection(req, if job == "history" { "sources" } else { "ids" })?;
            ids.len() == state.selection.len() && ids.iter().all(|id| state.selection.contains(id))
        };
        if job != state.job || !same {
            return Err("Another import is in progress".into());
        }
    }
    let index = state.index.clone();
    let mut status = json!({"scanning":state.job == "scan", "busy":!state.job.is_empty(),
        "progress":state.progress,"errors":state.errors,"moved":[], "sources":[], "sessions":[]});
    if state.job != "move" {
        status["moved"] = crate::agents::rows(
            db,
            "SELECT m.agent,a.title,a.cwd,m.key FROM import_moves m JOIN agents a ON a.id=m.agent WHERE m.acked=0 ORDER BY m.rowid",
            [],
        )?;
    }
    drop(state);
    if let Some(index) = index {
        status["sources"] = Value::Array(index.sources.clone());
        status["sessions"] = Value::Array(index.sessions.clone());
    }
    Ok(status)
}

fn worker(action: &str, ids: &[String], index: Option<&Index>) -> Result<(Index, String)> {
    let message = match action {
        "history" => {
            let selected: Vec<_> = ids.iter().map(String::as_str).collect();
            history(&selected, None, true)?;
            STATE.lock().unwrap().progress.clone()
        }
        "move" => {
            let _lock = import_lock()?;
            let mut dest = Store::open()?;
            let (_, paseo) = roots(None)?;
            dest.paseo(&paseo.join("agents"));
            let mut moved = 0;
            for (n, id) in ids.iter().enumerate() {
                let item = &index.unwrap().items[id];
                progress(format!(
                    "Moving {} of {} · {}",
                    n + 1,
                    ids.len(),
                    item.title
                ));
                space()?;
                match migrate(&dest, item) {
                    Ok(()) => moved += 1,
                    Err(e) => error(format!("{}: {e}", item.title)),
                }
            }
            dest.link()?;
            format!("Moved {moved} of {} sessions", ids.len())
        }
        _ => "Scanned just now".into(),
    };
    Ok((catalog::scan()?, message))
}

pub(super) fn stage(item: &Item) -> Result<(Connection, String)> {
    let mut store = Store::scratch()?;
    if let Some(m) = &item.owner {
        store.meta.insert(m.key.clone(), m.clone());
    }
    match item.source {
        "omp" => omp::journal(
            &mut store,
            &item.path,
            false,
            modified(&item.path),
            fs::File::open(&item.path)?,
        )?,
        "agy" | "agy2" => {
            let (home, _) = roots(None)?;
            agy::run(
                &mut store,
                &home,
                item.source,
                agy::one(&item.path, &item.external)?,
            )?;
        }
        source => native::journal(&mut store, source, &item.path)?,
    }
    if let Some(e) = store.report.errors.first() {
        return Err(text(e, "reason").to_owned().into());
    }
    store.apply_meta()?;
    let agent = store
        .db
        .query_row(
            "SELECT id FROM agents WHERE source=? AND external_id=? AND EXISTS(
        SELECT 1 FROM events WHERE agent=agents.id AND kind IN ('user','assistant','tool_call'))",
            params![provider(item.source), item.external],
            |r| r.get(0),
        )
        .optional()?
        .ok_or("Incomplete or changed session journal")?;
    Ok((store.db, agent))
}

struct Preview {
    key: String,
    db: Connection,
    agent: String,
}
static PREVIEW: Mutex<Option<Preview>> = Mutex::new(None);
fn preview(item: &Item, req: &Value) -> Result<Value> {
    if item.source == "paseo" {
        return Err("No provider journal is available to preview".into());
    }
    if provider(item.source) == "agy" {
        return agy::preview(&item.path, &item.external, req);
    }
    let key = item.key();
    let mut cache = PREVIEW.lock().unwrap();
    let initial = req["before"].is_null() && req["after"].is_null() && req["tool"].is_null();
    if initial || cache.as_ref().is_none_or(|p| p.key != key) {
        let (db, agent) = stage(item)?;
        *cache = Some(Preview { key, db, agent });
    }
    let preview = cache.as_ref().unwrap();
    let page = crate::desktop::preview(&preview.db, &preview.agent, req)?;
    if req["windowed"] != true && page["more"] == false {
        *cache = None;
    }
    Ok(page)
}

pub(super) fn signature(item: &Item) -> Result<String> {
    if provider(item.source) == "agy" {
        let account = agy::one(&item.path, &item.external)?;
        let current = account
            .items
            .get(&item.external)
            .ok_or("Missing AGY conversation")?;
        if current.running {
            return Err("Antigravity still reports activity".into());
        }
        agy::signature(current)
    } else {
        stamp(&item.path)
    }
}

fn migrate(dest: &Store, item: &Item) -> Result<()> {
    let source = provider(item.source);
    let existing: Option<String> = dest
        .db
        .query_row(
            "SELECT id FROM agents WHERE source=? AND external_id=?",
            params![source, item.external],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = &existing {
        available(&dest.db, id)?;
    }
    if !Path::new(&item.cwd).is_dir() {
        return Err("Working directory no longer exists".into());
    }
    let key = item.key();
    let path_key = format!("{source}:{}", item.path.display());
    let owner = dest
        .meta
        .get(&key)
        .or_else(|| dest.meta.get(&path_key))
        .filter(|m| !m.archived);
    if owner.map(|m| &m.id) != item.owner.as_ref().map(|m| &m.id)
        || dest.duplicates.contains(&key)
        || dest.duplicates.contains(&path_key)
    {
        return Err("Source ownership changed. Rescan before moving.".into());
    }
    let Some(owner) = owner else {
        if item.running {
            return Err("Pause the source first and rescan".into());
        }
        return finish_move(dest, item, existing.as_deref(), None);
    };
    let idle = paseo::inspect(&dest.db, owner)?;
    let stopped = idle.is_none();
    let paused = if let Some(stamp) = idle {
        stamp
    } else {
        if source == "agy" {
            let path = agy::journal_path(&item.path, &item.external);
            let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            if !db.prepare("SELECT 1 FROM steps LIMIT 1")?.exists([])? {
                return Err("No transcript to move".into());
            }
        } else {
            // Validate the full journal and its referenced blobs before interrupting the source.
            drop(stage(item)?);
        }
        paseo::stop(&dest.db, owner)?
    };
    let result = finish_move(dest, item, existing.as_deref(), Some(paused));
    match result {
        Err(e) if stopped => {
            Err(format!("Paseo paused, but the session was not moved: {e}").into())
        }
        other => other,
    }
}

fn finish_move(
    dest: &Store,
    item: &Item,
    existing: Option<&str>,
    paused: Option<String>,
) -> Result<()> {
    let version = signature(item)?;
    if paused.is_none() && version != item.version {
        return Err("Session changed after scanning. Rescan before moving.".into());
    }
    let (mut stage, staged) = stage(item)?;
    if signature(item)? != version {
        return Err("Source changed during final sync. Rescan and retry.".into());
    }
    if let Some(m) = &item.owner
        && paseo::inspect(&dest.db, m)? != paused
    {
        return Err("Paseo activity changed during final sync".into());
    }
    publish(&mut stage, &staged, existing, Some((item, &version)))?;
    Ok(())
}

pub(super) fn publish(
    stage: &mut Connection,
    staged: &str,
    existing: Option<&str>,
    movement: Option<(&Item, &str)>,
) -> Result<u64> {
    let agent = existing.unwrap_or(staged);
    space()?;
    stage.busy_timeout(std::time::Duration::from_secs(10))?;
    stage.execute(
        "ATTACH DATABASE ? AS ply",
        [crate::home().join("sessions.db").to_string_lossy()],
    )?;
    stage.execute_batch("PRAGMA ply.synchronous=FULL; PRAGMA foreign_keys=ON")?;
    let tx = stage.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Ownership, the final transcript, and the delivery key must commit together.
    if tx
        .prepare(
            "SELECT 1 FROM ply.agents WHERE id=?1 AND (state!='idle'
        OR EXISTS(SELECT 1 FROM ply.inbox WHERE agent=?1)
        OR EXISTS(SELECT 1 FROM ply.import_moves WHERE agent=?1)
        OR EXISTS(SELECT 1 FROM ply.events WHERE agent=?1 AND key IS NULL))",
        )?
        .exists([agent])?
    {
        return Err("Session is already active in Plywake".into());
    }
    tx.execute("INSERT INTO ply.agents(id,title,title_source,cwd,model,effort,source,external_id,created,updated)
        SELECT ?1,title,title_source,cwd,model,effort,source,external_id,created,updated FROM main.agents WHERE id=?2
        ON CONFLICT(id) DO UPDATE SET title=CASE WHEN title_source='import' THEN excluded.title ELSE title END,
        cwd=excluded.cwd,model=excluded.model,effort=excluded.effort,created=min(created,excluded.created),updated=excluded.updated", params![agent,staged])?;
    if movement.is_some() && existing.is_some() {
        tx.execute(
            "DELETE FROM ply.events WHERE agent=?1 AND NOT EXISTS(SELECT 1 FROM main.events s
            WHERE s.key='i:'||?2||substr(ply.events.key,3+length(?1)))",
            params![agent, staged],
        )?;
    }
    let count = tx.execute("INSERT INTO ply.events(agent,kind,body,data,time,key)
        SELECT ?1,kind,body,data,time,'i:'||?1||substr(key,3+length(?2)) FROM main.events WHERE agent=?2 ORDER BY seq
        ON CONFLICT(key) DO UPDATE SET kind=excluded.kind,body=excluded.body,data=excluded.data,time=excluded.time
        WHERE kind<>excluded.kind OR body<>excluded.body OR data IS NOT excluded.data OR time<>excluded.time", params![agent,staged])?;
    tx.execute(
        "INSERT OR REPLACE INTO ply.import_refs SELECT ref,? FROM main.import_refs",
        [agent],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO ply.import_parents SELECT ?,ref FROM main.import_parents",
        [agent],
    )?;
    if let Some((item, version)) = movement {
        if provider(item.source) == "agy"
            && (item.source != "agy2"
                || !agy::journal_path(&item.path, &item.external).starts_with(&item.path))
        {
            let profile = item.source;
            if profile == "agy2" {
                tx.execute(
                    "UPDATE ply.agents SET model='agy2/gemini-4-neon' WHERE id=? AND model='neon'",
                    [agent],
                )?;
            }
            // The Paseo relay still writes to the original Antigravity conversation.
            if item.owner.is_none() {
                tx.execute(
                    "INSERT INTO ply.events(agent,kind,body,time,data)
                    SELECT id,'session',external_id,?2,json_object('profile',?3,'imported',json('true'))
                    FROM ply.agents WHERE id=?1 AND (model='neon' OR model='agy2/gemini-4-neon')",
                    params![agent, crate::now(), profile],
                )?;
            }
        }
        let key = match &item.owner {
            Some(owner) => {
                let id = owner.id.as_str();
                let safe = id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
                format!("move:paseo:{}:{}", if safe { id } else { "" }, crate::id())
            }
            None => format!("move:{}", crate::id()),
        };
        tx.execute(
            "INSERT INTO ply.import_moves(agent,key) VALUES(?,?)",
            params![agent, key],
        )?;
        if signature(item)? != version {
            return Err("Source changed during final sync. Rescan and retry.".into());
        }
    }
    space()?;
    tx.commit()?;
    Ok(count as u64)
}
