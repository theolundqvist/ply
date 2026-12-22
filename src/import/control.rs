use super::*;
use catalog::{Index, Item, provider};
use std::{
    borrow::Cow,
    sync::{LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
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

#[derive(Default)]
struct Spend {
    running: bool,
    completed: Option<Instant>,
    revision: u64,
    data: Value,
}
static SPEND: LazyLock<Mutex<Spend>> = LazyLock::new(Default::default);

fn spending(req: &Value) -> Result<Value> {
    let mut state = SPEND.lock().unwrap();
    if !state.running
        && (req["refresh"] == true
            || state
                .completed
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(300)))
    {
        thread::Builder::new()
            .name("import-spend".into())
            .spawn(|| {
                let result = spend::scan(|partial| {
                    let mut state = SPEND.lock().unwrap();
                    if state.data["days"].is_null() {
                        state.revision += 1;
                        state.data = partial;
                    }
                });
                let mut state = SPEND.lock().unwrap();
                state.data = result.unwrap_or_else(|e| json!({"error":e.to_string()}));
                state.revision += 1;
                state.running = false;
                state.completed = Some(Instant::now());
            })?;
        state.running = true;
    }
    let mut reply = json!({"busy":state.running,"revision":state.revision});
    if req["since"].as_u64() != Some(state.revision) {
        reply["data"] = state.data.clone();
    }
    Ok(reply)
}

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

const CONTINUE: &str = "Moved to Ply, continue.";

pub(crate) fn continue_children(db: &Connection, agent: &str, key: &str, body: &str) -> Result<()> {
    if body != CONTINUE || !key.starts_with("move:") {
        return Ok(());
    }
    let mut pending = db.prepare_cached(
        "DELETE FROM import_continuations WHERE root=?1 AND EXISTS(
             SELECT 1 FROM import_moves WHERE agent=?1 AND key=?2 AND acked=0)
         RETURNING agent,(SELECT m.key FROM import_moves m JOIN agents a ON a.id=m.agent
             WHERE m.agent=import_continuations.agent AND a.state NOT IN ('killed','killing'))",
    )?;
    let mut rows = pending.query((agent, key))?;
    while let Some(row) = rows.next()? {
        let child = row.get_ref(0)?.as_str()?;
        let Some(key) = row.get_ref(1)?.as_str_or_null()? else {
            continue;
        };
        let data = json!({"mode":"queue","sender":null,"attachments":[]});
        crate::deliver(db, child, CONTINUE, "queue", key, data)?;
    }
    Ok(())
}

pub(crate) fn request(db: &Connection, req: &Value) -> Result<Value> {
    let action = text(req, "action");
    if action == "spend" {
        return spending(req);
    }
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
        crate::cockpit::moved(db)?;
    }
    let mut state = STATE.lock().unwrap();
    let job = match action {
        "status"
            if state.index.is_none()
                && (req["recover"] != true
                    || db.prepare("SELECT 1 FROM import_archives")?.exists([])?) =>
        {
            "scan"
        }
        "status" | "ack" => "",
        "scan" | "history" | "move" => action,
        _ => return Err("Unknown import action".into()),
    };
    if !job.is_empty() && state.job.is_empty() {
        let ids = match job {
            "history" => {
                let selected = if req["sources"].is_null() {
                    PROVIDERS.iter().map(|s| s.to_string()).collect()
                } else {
                    let mut sources = selection(req, "sources")?;
                    if sources.iter().any(|s| s == "agy2") {
                        sources.retain(|s| s != "agy2");
                        if !sources.iter().any(|s| s == "agy") {
                            sources.push("agy".into());
                        }
                    }
                    sources
                };
                if selected.iter().any(|s| !PROVIDERS.contains(&s.as_str())) {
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
            let outcome = std::panic::catch_unwind(|| worker(&action, &ids, index));
            let mut state = STATE.lock().unwrap();
            match outcome {
                Ok(Ok((new, message))) => {
                    state.index = Some(new);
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
                .eq(PROVIDERS.iter().copied())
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
            "SELECT m.agent,a.source||':'||a.external_id AS id,a.title,a.cwd,m.key,
                    coalesce(json_extract(r.request,'$[2][2]'),?1) AS message
             FROM import_moves m JOIN agents a ON a.id=m.agent LEFT JOIN receipts r ON r.key=m.key
             WHERE m.acked=0 AND NOT EXISTS(SELECT 1 FROM import_archives WHERE root=m.agent)
             ORDER BY m.rowid",
            [CONTINUE],
        )?;
    }
    drop(state);
    if let Some(index) = index {
        status["sources"] = Value::Array(index.sources.clone());
        status["shared"] = Value::Array(index.shared.clone());
        status["sessions"] = Value::Array(index.sessions.clone());
    }
    Ok(status)
}

fn worker(action: &str, ids: &[String], index: Option<Arc<Index>>) -> Result<(Arc<Index>, String)> {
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
            let mut current = index.unwrap();
            let index = Arc::make_mut(&mut current);
            let mut moved = 0;
            for (n, id) in ids.iter().enumerate() {
                let item = &index.items[id];
                progress(format!(
                    "Moving {} of {} · {}",
                    n + 1,
                    ids.len(),
                    item.title
                ));
                space()?;
                let children = index
                    .children
                    .get(id)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                match migrate(&dest, item, children) {
                    Ok(()) => {
                        let root: Option<String> = dest
                            .db
                            .prepare_cached(
                                "SELECT p.root FROM agents a JOIN import_archives p ON p.agent=a.id
                                 WHERE a.source=? AND a.external_id=? AND p.agent=p.root",
                            )?
                            .query_row((provider(item.source), &item.external), |r| r.get(0))
                            .optional()?;
                        if root.is_none_or(|root| finish_archive(&dest.db, &root, &item.title)) {
                            moved += 1;
                        }
                        for item in std::iter::once(item)
                            .chain(children)
                            .filter(|i| !i.imported)
                        {
                            for row in &mut index.sources {
                                let own = row["id"] == item.source;
                                if own || (item.owner.is_some() && row["id"] == "paseo") {
                                    row["matched"] = (row["matched"].as_u64().unwrap() + 1).into();
                                    if own && item.owner.is_some() {
                                        row["overlap_imported"] =
                                            (row["overlap_imported"].as_u64().unwrap_or_default()
                                                + 1)
                                            .into();
                                    }
                                }
                            }
                        }
                        index.items.remove(id);
                        index.children.remove(id);
                    }
                    Err(e) => error(format!("{}: {e}", item.title)),
                }
            }
            dest.link()?;
            index
                .sessions
                .retain(|row| index.items.contains_key(text(row, "id")));
            return Ok((current, format!("Moved {moved} of {} sessions", ids.len())));
        }
        _ => {
            let db = crate::db()?;
            let pending = db
                .prepare(
                    "SELECT p.root,a.title FROM import_archives p
                     JOIN agents a ON a.id=p.root WHERE p.root=p.agent",
                )?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if !pending.is_empty() {
                let _lock = import_lock()?;
                for (root, title) in pending {
                    finish_archive(&db, &root, &title);
                }
            }
            "Scanned just now".into()
        }
    };
    Ok((Arc::new(catalog::scan()?), message))
}

fn finish_archive(db: &Connection, root: &str, title: &str) -> bool {
    if let Err(e) = paseo::archive_tree(db, root) {
        error(format!(
            "{title} was imported but could not be archived in Paseo: {e}. Rescan to retry without importing again."
        ));
        return false;
    }
    true
}

pub(super) fn stage(item: &Item) -> Result<(Connection, String)> {
    let mut store = Store::scratch()?;
    let agent = stage_into(&mut store, item)?;
    Ok((store.db, agent))
}

fn stage_into(store: &mut Store, item: &Item) -> Result<String> {
    let meta = Arc::make_mut(&mut store.meta);
    meta.clear();
    if let Some(m) = &item.owner {
        meta.insert(m.key.clone(), m.clone());
    }
    match item.source {
        "omp" => omp::journal(
            store,
            &item.path,
            false,
            modified(&item.path),
            fs::File::open(&item.path)?,
        )?,
        "agy" | "agy2" => {
            let (home, _) = roots(None)?;
            agy::run(store, &home, agy::one(&item.path, &item.external)?)?;
        }
        source => native::journal(store, source, &item.path)?,
    }
    if let Some(e) = store.report.errors.first() {
        return Err(text(e, "reason").to_owned().into());
    }
    if item.owner.is_some() {
        store.apply_meta()?;
    }
    let agent = store
        .db
        .query_row(
            "SELECT id FROM agents WHERE source=? AND external_id=? AND EXISTS(
        SELECT 1 FROM events WHERE agent=agents.id AND (kind IN ('user','assistant','tool_call')
            OR (?3 AND kind='session_init' AND body<>'')))",
            params![
                provider(item.source),
                item.external,
                !item.parent.is_empty() && !item.running
            ],
            |r| r.get(0),
        )
        .optional()?
        .ok_or("Incomplete or changed session journal")?;
    Ok(agent)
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
        // ACP updates SQLite bookkeeping during replay. Compare the append-only step tail instead.
        use sha2::{Digest, Sha256};
        let db = Connection::open_with_flags(
            agy::journal_path(&item.path, &item.external),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        Ok(db.query_row(
            "SELECT idx,status,step_payload FROM steps ORDER BY idx DESC LIMIT 1",
            [],
            |row| {
                let payload = row.get_ref(2)?.as_bytes_or_null()?.unwrap_or_default();
                Ok(format!(
                    "{:?}:{}:{}:{:x}",
                    current.steps,
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    Sha256::digest(payload)
                ))
            },
        )?)
    } else {
        stamp(&item.path)
    }
}

struct Member<'a> {
    item: Cow<'a, Item>,
    existing: Option<String>,
    staged: Option<String>,
    parent: Option<usize>,
    running: bool,
    version: String,
}

impl Member<'_> {
    fn agent(&self) -> &str {
        self.existing.as_deref().or(self.staged.as_deref()).unwrap()
    }
}

fn references(db: &Connection, agent: &str, item: &Item) -> Result<Vec<String>> {
    let parent: Option<String> = db
        .prepare_cached("SELECT ref FROM import_parents WHERE agent=?")?
        .query_row([agent], |r| r.get(0))
        .optional()?;
    if parent.as_deref().unwrap_or_default() != item.parent {
        return Err("Session parent changed. Rescan before moving.".into());
    }
    let refs = db
        .prepare_cached("SELECT ref FROM import_refs WHERE agent=?")?
        .query_map([agent], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    if !refs.contains(&item.key())
        || item
            .owner
            .as_ref()
            .is_some_and(|m| !refs.contains(&format!("paseo:{}", m.id)))
    {
        return Err("Session journal does not match the selected source".into());
    }
    Ok(refs)
}

type Roster = HashMap<String, Value>;

fn roster(dest: &Store, root: &Item, children: &[Item]) -> Result<Roster> {
    let owners: HashSet<_> = std::iter::once(root)
        .chain(children)
        .filter_map(|item| item.owner.as_ref().map(|m| m.id.as_str()))
        .collect();
    if owners.is_empty() {
        return Ok(Roster::new());
    }
    let rows = paseo::list()?;
    for (id, row) in &rows {
        if !owners.contains(paseo::parent(row)) || owners.contains(id.as_str()) {
            continue;
        }
        let independent = dest
            .db
            .prepare_cached(
                "SELECT 1 FROM import_refs r JOIN import_moves m ON m.agent=r.agent
             JOIN agents a ON a.id=r.agent WHERE r.ref=?1 AND m.acked=1 AND a.parent IS NULL",
            )?
            .exists([format!("paseo:{id}")])?;
        if !independent {
            return Err("Paseo has another subagent. Rescan before moving.".into());
        }
    }
    Ok(rows)
}

fn running_in_paseo(dest: &Store, m: &Meta, roster: &Roster) -> Result<bool> {
    let current = paseo::check_owner(&dest.db, m)?;
    let row = roster
        .get(&m.id)
        .ok_or("Paseo agent unavailable. Rescan before moving.")?;
    if current.parent != m.parent {
        return Err("Paseo ownership changed. Rescan before moving.".into());
    }
    Ok(!paseo::idle(m, row)?)
}

fn prepare<'a>(dest: &Store, item: &'a Item, roster: &Roster) -> Result<Member<'a>> {
    if let Some(reason) = &item.blocked {
        return Err(reason.clone().into());
    }
    if (item.parent.is_empty() || item.running) && !Path::new(&item.cwd).is_dir() {
        return Err("Working directory no longer exists".into());
    }
    let source = provider(item.source);
    let existing: Option<String> = dest
        .db
        .prepare_cached("SELECT id FROM agents WHERE source=? AND external_id=?")?
        .query_row(params![source, item.external], |r| r.get(0))
        .optional()?;
    if let Some(id) = &existing {
        available(&dest.db, id)?;
    }
    let key = item.key();
    let path_key = format!("{source}:{}", item.path.display());
    let owner = item.owner.as_ref();
    let owners = [dest.meta.get(&key), dest.meta.get(&path_key)];
    if owners.into_iter().flatten().any(|m| {
        m.archived || owner.is_none_or(|o| o.id != m.id || o.key != m.key || o.path != m.path)
    }) || (owner.is_some() && owners.iter().all(Option::is_none))
        || dest.duplicates.contains(&key)
        || dest.duplicates.contains(&path_key)
        || owner.is_some_and(|m| dest.duplicates.contains(&format!("paseo:{}", m.id)))
    {
        return Err("Source ownership changed. Rescan before moving.".into());
    }
    let mut item = Cow::Borrowed(item);
    let mut running = item.running;
    if source == "agy" {
        let path = agy::journal_path(&item.path, &item.external);
        let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        if !db.prepare("SELECT 1 FROM steps LIMIT 1")?.exists([])? {
            return Err("No transcript to move".into());
        }
        if owner.is_none()
            && let Some(sibling) = match item.path.file_name().and_then(|s| s.to_str()) {
                Some("antigravity-cli") => Some("antigravity-cli-2"),
                Some("antigravity-cli-2") => Some("antigravity-cli"),
                _ => None,
            }
        {
            let root = item.path.with_file_name(sibling);
            if root.join("conversation_summaries.db").is_file()
                && agy::journal_path(&root, &item.external) == path
                && agy::one(&root, &item.external)?.items[&item.external].running
            {
                item.to_mut().path = root;
            }
        }
        let account = agy::one(&item.path, &item.external)?;
        let current = &account.items[&item.external];
        let parent = match owner.filter(|m| !m.parent.is_empty()) {
            Some(m) => format!("paseo:{}", m.parent),
            None if !current.parent.is_empty() => format!("agy:{}", current.parent),
            _ => String::new(),
        };
        if parent != item.parent {
            return Err("Antigravity parent changed. Rescan before moving.".into());
        }
        running = current.running;
    }
    if let Some(m) = owner {
        let active = running_in_paseo(dest, m, roster)?;
        if source == "agy" && running && !active {
            return Err("Antigravity still reports activity".into());
        }
        running = active;
    } else if running && source != "agy" {
        return Err("Pause the source first and rescan".into());
    }
    if running && !item.running && !item.parent.is_empty() {
        return Err("Session started after scanning. Rescan before moving.".into());
    }
    Ok(Member {
        item,
        existing,
        staged: None,
        parent: None,
        running,
        version: String::new(),
    })
}

fn sync(dest: &Store, stage: &mut Store, member: &mut Member) -> Result<Vec<String>> {
    let item = &member.item;
    let source = provider(item.source);
    member.version = signature(item)?;
    let version = &member.version;
    if item.owner.is_none() && source != "agy" && *version != item.version {
        return Err("Session changed after scanning. Rescan before moving.".into());
    }
    if let Some(id) = member.existing.as_deref().filter(|_| item.owner.is_none()) {
        let (key, stamp) = match source {
            "agy" => (
                format!("agy:{}:{}", item.path.display(), item.external),
                agy::signature(&agy::one(&item.path, &item.external)?.items[&item.external])?,
            ),
            "omp" => (
                item.path.to_string_lossy().into_owned(),
                format!("usage2:{version}"),
            ),
            _ => (
                format!("{source}:{}", item.path.display()),
                format!("usage2:{version}"),
            ),
        };
        if dest
            .db
            .prepare_cached(
                "SELECT 1 FROM import_files WHERE path=? AND stamp=? AND EXISTS(
                 SELECT 1 FROM events WHERE agent=? AND kind IN ('user','assistant','tool_call'))",
            )?
            .exists((key, stamp, id))?
        {
            return references(&dest.db, id, item);
        }
    }
    let agent = stage_into(stage, item)?;
    let refs = references(&stage.db, &agent, item)?;
    member.staged = Some(agent);
    Ok(refs)
}

fn check_idle(dest: &Store, member: &Member, roster: &Roster) -> Result<()> {
    if let Some(m) = &member.item.owner
        && running_in_paseo(dest, m, roster)?
    {
        return Err("Paseo resumed work. Pause the session and rescan.".into());
    }
    if signature(&member.item)? != member.version {
        return Err("Source changed during final sync. Rescan and retry.".into());
    }
    Ok(())
}

fn migrate(dest: &Store, root: &Item, children: &[Item]) -> Result<()> {
    let mut scratch = Store::scratch()?;
    let mut members: Vec<Member> = Vec::with_capacity(children.len() + 1);
    let mut aliases = HashMap::new();
    let total = children.len() + 1;
    progress(format!("Checking {total} sessions · {}", root.title));
    let initial = roster(dest, root, children)?;
    for item in std::iter::once(root).chain(children) {
        progress(format!(
            "Reading {} of {total} · {}",
            members.len() + 1,
            item.title
        ));
        let mut member = prepare(dest, item, &initial)?;
        if members.is_empty() != item.parent.is_empty() {
            return Err("Invalid session tree. Rescan before moving.".into());
        }
        if !item.parent.is_empty() {
            member.parent = Some(*aliases.get(&item.parent).ok_or("Missing session parent")?);
        }
        if let Some(id) = &member.existing {
            let (parent, creator, proposed): (Option<String>, Option<String>, bool) = dest
                .db
                .prepare_cached(
                    "SELECT parent,creator,EXISTS(SELECT 1 FROM import_parents WHERE agent=?1)
                     FROM agents WHERE id=?1",
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let expected = member.parent.and_then(|p| members[p].existing.as_ref());
            if parent != creator
                || parent.is_some() && parent.as_ref() != expected
                || member.parent.is_none() && proposed
            {
                return Err("Session already belongs to a different tree in Ply".into());
            }
        }
        let refs = if !member.running {
            sync(dest, &mut scratch, &mut member)?
        } else if provider(item.source) == "agy" {
            let mut refs = vec![item.key()];
            if let Some(m) = &item.owner {
                refs.push(format!("paseo:{}", m.id));
            }
            refs
        } else {
            let (journal, agent) = stage(item)?;
            references(&journal, &agent, item)?
        };
        for alias in refs {
            if dest
                .db
                .prepare_cached("SELECT 1 FROM import_refs WHERE ref=? AND agent IS NOT ?")?
                .exists((&alias, member.existing.as_deref()))?
                || aliases.insert(alias, members.len()).is_some()
            {
                return Err("Multiple sessions claim the same source".into());
            }
        }
        members.push(member);
    }
    if !catalog::task_leases(children.iter())?.is_empty() {
        return Err("An OMP task has a writer. Pause it and rescan.".into());
    }
    if members.iter().any(|m| m.running) && members.iter().any(|m| !m.running) {
        progress(format!("Checking {total} sessions before pausing"));
        let before = roster(dest, root, children)?;
        for member in members.iter().filter(|m| !m.running) {
            check_idle(dest, member, &before)?;
        }
    }
    space()?;
    let mut pausing = false;
    let result = (|| -> Result<()> {
        for (index, member) in members.iter_mut().enumerate().filter(|(_, m)| m.running) {
            let item = &member.item;
            progress(format!("Pausing · {}", item.title));
            if let Some(m) = &item.owner {
                if paseo::inspect(&dest.db, m)? {
                    member.running = false;
                } else {
                    pausing = true;
                    paseo::stop(&dest.db, m)?;
                }
            } else {
                pausing = true;
                member.running = agy::pause(&item.path, &item.external)?;
            }
            progress(format!("Syncing · {}", item.title));
            let refs = sync(dest, &mut scratch, member)?;
            if refs.iter().any(|r| aliases.get(r) != Some(&index)) {
                return Err("Session references changed while pausing".into());
            }
        }
        progress(format!("Verifying {total} sessions"));
        let final_state = roster(dest, root, children)?;
        for member in &members {
            check_idle(dest, member, &final_state)?;
        }
        progress(format!(
            "Saving {} events · {total} sessions",
            scratch.report.events
        ));
        publish_with(&mut scratch.db, |tx| publish_tree(tx, &members))?;
        Ok(())
    })();
    match result {
        Err(e) if pausing => {
            Err(format!("A source may be paused. The session tree was not moved: {e}").into())
        }
        other => other,
    }
}

fn publish_tree(tx: &Connection, members: &[Member]) -> Result<u64> {
    let mut events = 0;
    let retiring = members.iter().any(|m| m.item.owner.is_some());
    for member in members {
        let agent = member.agent();
        if let Some(staged) = &member.staged {
            events += copy_session(tx, staged, member.existing.as_deref(), true)?;
        } else {
            check_available(tx, agent)?;
        }
        if let Some(parent) = member.parent {
            let linked = tx.execute(
                "UPDATE ply.agents SET parent=?1,creator=?1,state=?4 WHERE id=?2
                 AND ((parent IS NULL AND creator IS NULL) OR (parent=?1 AND creator=?1))
                 AND EXISTS(SELECT 1 FROM ply.import_parents p JOIN ply.import_refs r ON r.ref=p.ref
                     WHERE p.agent=?2 AND p.ref=?3 AND r.agent=?1)",
                params![
                    members[parent].agent(),
                    agent,
                    member.item.parent,
                    if member.running { "idle" } else { "killed" }
                ],
            )?;
            if linked != 1 {
                return Err("Could not verify the imported session parent".into());
            }
            if member.running {
                tx.execute(
                    "INSERT INTO ply.import_continuations VALUES(?,?)",
                    (members[0].agent(), agent),
                )?;
            }
        }
        claim(tx, agent, &member.item)?;
        if retiring {
            let source = member
                .item
                .owner
                .as_ref()
                .map(|m| paseo::archive_source(m, &member.item, &member.version));
            tx.prepare_cached(
                "INSERT INTO ply.import_archives(root,agent,depth,source)
                 VALUES(?1,?2,coalesce((SELECT depth+1 FROM ply.import_archives WHERE agent=?3),0),?4)",
            )?
            .execute(params![
                members[0].agent(),
                agent,
                member.parent.map(|p| members[p].agent()),
                source
            ])?;
        }
    }
    for member in members {
        if signature(&member.item)? != member.version {
            return Err("Source changed during final sync. Rescan and retry.".into());
        }
    }
    Ok(events)
}

pub(super) fn publish(stage: &mut Connection, staged: &str, existing: Option<&str>) -> Result<u64> {
    publish_with(stage, |tx| copy_session(tx, staged, existing, false))
}

fn publish_with(
    stage: &mut Connection,
    copy: impl FnOnce(&Connection) -> Result<u64>,
) -> Result<u64> {
    space()?;
    stage.busy_handler(Some(crate::daemon::wait_for_writer))?;
    stage.execute(
        "ATTACH DATABASE ? AS ply",
        [crate::home().join("sessions.db").to_string_lossy()],
    )?;
    stage.execute_batch("PRAGMA ply.synchronous=FULL; PRAGMA foreign_keys=ON")?;
    // Parsing is offline. Bound the atomic copy and FTS indexing, which
    // monopolize the live database's only writer even in WAL mode.
    publish_transaction(stage, Duration::from_secs(120), copy)
}

fn publish_transaction(
    stage: &mut Connection,
    budget: Duration,
    copy: impl FnOnce(&Connection) -> Result<u64>,
) -> Result<u64> {
    let tx = stage.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let deadline = Instant::now() + budget;
    tx.progress_handler(10_000, Some(move || Instant::now() >= deadline));
    let result = copy(&tx);
    tx.progress_handler(0, None::<fn() -> bool>);
    if Instant::now() >= deadline {
        return Err("Import took too long to publish; session rolled back. Retry when the host is less busy.".into());
    }
    let count = result?;
    tx.commit()?;
    Ok(count)
}

fn check_available(tx: &Connection, agent: &str) -> Result<()> {
    if tx
        .prepare_cached(
            "SELECT 1 FROM ply.agents WHERE id=?1 AND (state!='idle'
        OR EXISTS(SELECT 1 FROM ply.inbox WHERE agent=?1)
        OR EXISTS(SELECT 1 FROM ply.import_moves WHERE agent=?1)
        OR EXISTS(SELECT 1 FROM ply.events WHERE agent=?1 AND +key IS NULL))",
        )?
        .exists([agent])?
    {
        return Err("Session is already active in Ply".into());
    }
    Ok(())
}

fn copy_session(
    tx: &Connection,
    staged: &str,
    existing: Option<&str>,
    movement: bool,
) -> Result<u64> {
    let agent = existing.unwrap_or(staged);
    check_available(tx, agent)?;
    tx.execute("INSERT INTO ply.agents(id,title,title_source,cwd,model,effort,source,external_id,created,updated)
        SELECT ?1,title,title_source,cwd,model,effort,source,external_id,created,updated FROM main.agents WHERE id=?2
        ON CONFLICT(id) DO UPDATE SET title=CASE WHEN title_source='import' THEN excluded.title ELSE title END,
        cwd=excluded.cwd,model=excluded.model,effort=excluded.effort,created=min(created,excluded.created),updated=excluded.updated", params![agent,staged])?;
    if movement && existing.is_some() {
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
        "INSERT OR REPLACE INTO ply.import_refs SELECT ref,? FROM main.import_refs WHERE agent=?",
        (agent, staged),
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO ply.import_parents SELECT ?,ref FROM main.import_parents WHERE agent=?",
        (agent, staged),
    )?;
    space()?;
    Ok(count as u64)
}

fn claim(tx: &Connection, agent: &str, item: &Item) -> Result<()> {
    if provider(item.source) == "agy" {
        let profile = agy::profile(&item.path);
        // An empty session ID keeps the account preference without resuming in a different store.
        let native = if profile == "agy2" {
            let shared = !agy::journal_path(&item.path, &item.external).starts_with(&item.path);
            shared == crate::provider::agy2_shared()
        } else {
            true
        };
        tx.execute(
            "INSERT INTO ply.events(agent,kind,body,time,data)
             SELECT id,'session',CASE WHEN ?4 THEN external_id ELSE '' END,?2,
                json_object('profile',?3,'imported',json('true'))
             FROM ply.agents WHERE id=?1 AND (model='neon' OR model='agy2/gemini-4-neon')",
            params![agent, crate::now(), profile, native],
        )?;
    }
    let key = format!("move:{}", crate::id());
    tx.execute(
        "INSERT INTO ply.import_moves(agent,key,acked) VALUES(?,?,?)",
        params![agent, key, !item.parent.is_empty()],
    )?;
    Ok(())
}

#[test]
fn slow_publish_rolls_back_and_releases_the_writer() {
    let mut stage = Connection::open_in_memory().unwrap();
    stage
        .execute_batch("ATTACH ':memory:' AS ply; CREATE TABLE ply.events(seq INTEGER)")
        .unwrap();
    let result = publish_transaction(&mut stage, Duration::ZERO, |tx| {
        tx.execute("INSERT INTO ply.events VALUES(1)", [])?;
        tx.execute(
            "WITH RECURSIVE n(i) AS (VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i<10000)
             INSERT INTO ply.events SELECT i FROM n",
            [],
        )?;
        panic!("expired import should be interrupted during the copy");
    });
    assert!(result.unwrap_err().to_string().contains("rolled back"));
    assert!(stage.is_autocommit());
    assert!(
        !stage
            .prepare("SELECT 1 FROM ply.events")
            .unwrap()
            .exists([])
            .unwrap()
    );
    stage
        .execute("INSERT INTO ply.events VALUES(2)", [])
        .unwrap();
}
