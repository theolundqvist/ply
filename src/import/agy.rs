use super::*;
mod pause;
pub(super) use pause::pause;
use std::{
    collections::{BTreeMap, HashSet},
    io::{BufRead, BufReader, Write},
    os::fd::AsRawFd,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

#[derive(Default)]
pub(super) struct Conversation {
    pub cwd: String,
    pub title: String,
    pub parent: String,
    pub agent: String,
    pub updated: i64,
    pub steps: Option<i64>,
    pub file: Option<PathBuf>,
    pub running: bool,
}
pub(super) struct Account {
    pub root: PathBuf,
    pub items: BTreeMap<String, Conversation>,
    single: bool,
}
fn workspace(uri: &str) -> String {
    let Some(uri) = uri.strip_prefix("file://") else {
        return uri.to_owned();
    };
    let mut path = Vec::with_capacity(uri.len());
    let mut bytes = uri.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let mut probe = bytes.clone();
            if let (Some(a), Some(b)) = (
                probe.next().and_then(|b| (b as char).to_digit(16)),
                probe.next().and_then(|b| (b as char).to_digit(16)),
            ) {
                path.push((a * 16 + b) as u8);
                bytes = probe;
                continue;
            }
        }
        path.push(b);
    }
    String::from_utf8_lossy(&path).into_owned()
}
fn summaries(
    path: &Path,
    items: &mut BTreeMap<String, Conversation>,
    id: Option<&str>,
) -> Result<()> {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let live = if db
        .prepare("SELECT status,not_fully_idle FROM conversation_summaries")
        .is_ok()
    {
        "coalesce(not_fully_idle,0) OR coalesce(status,'') NOT IN ('','CASCADE_RUN_STATUS_IDLE','idle')"
    } else {
        "0"
    };
    let filter = if id.is_some() {
        " WHERE conversation_id=?"
    } else {
        ""
    };
    let mut q=db.prepare(&format!("SELECT conversation_id,coalesce(title,''),coalesce(nullif(workspace_uris,''),'[]'),coalesce(parent_conversation_id,''),coalesce(agent_name,''),step_count,CAST(round((julianday(last_modified_time)-2440587.5)*86400000) AS INTEGER),{live} FROM conversation_summaries{filter}"))?;
    let mut rows = q.query(rusqlite::params_from_iter(id))?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let item = items.entry(id).or_default();
        item.title = row.get(1)?;
        let uris: Value = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
        item.cwd = workspace(uris[0].as_str().unwrap_or_default());
        item.parent = row.get(3)?;
        item.agent = row.get(4)?;
        item.steps = row.get(5)?;
        item.updated = row.get::<_, Option<i64>>(6)?.unwrap_or_default().max(0);
        item.running = row.get(7)?;
    }
    Ok(())
}
fn location(home: &Path, path: Option<&Path>) -> (PathBuf, Option<PathBuf>) {
    let Some(root) = path else {
        return (home.join(".gemini/antigravity-cli"), None);
    };
    if root.is_file() {
        let dir = root.parent().unwrap();
        if root
            .file_name()
            .is_some_and(|x| x == "conversation_summaries.db")
        {
            return (dir.to_owned(), None);
        }
        return (
            dir.parent().unwrap_or(dir).to_owned(),
            Some(root.to_owned()),
        );
    }
    if root.file_name().is_some_and(|x| x == "conversations") {
        return (root.parent().unwrap().to_owned(), None);
    }
    for sub in [".gemini/antigravity-cli", "antigravity-cli", "agy"] {
        let dir = root.join(sub);
        if dir.is_dir() {
            return (dir, None);
        }
    }
    (root.to_owned(), None)
}
pub(super) fn signature(c: &Conversation) -> Result<String> {
    let mut s = format!("usage2:{:?}:{}", c.steps, c.updated);
    if let Some(p) = &c.file {
        s.push(':');
        s.push_str(&stamp(p)?);
        let wal = p.with_extension("db-wal");
        if wal.try_exists()? && wal.metadata()?.len() != 0 {
            s.push(':');
            s.push_str(&stamp(&wal)?);
        }
    }
    Ok(s)
}

fn secondary(root: &Path) -> Option<String> {
    let name = root.file_name()?.to_str()?;
    let profile = if let Some(n) = name.strip_prefix("antigravity-cli-") {
        format!("agy{n}")
    } else if name.starts_with("agy") {
        name.to_owned()
    } else {
        return None;
    };
    (profile != "agy" && crate::registry::agy_profile(&profile)).then_some(profile)
}

pub(super) fn profile(root: &Path) -> String {
    secondary(root).unwrap_or_else(|| "agy".into())
}

fn secondary_archive(home: &Path) -> Option<PathBuf> {
    ["antigravity-cli-2", "agy2"]
        .map(|dir| home.join(dir))
        .into_iter()
        .find(|root| root.is_dir())
}

pub(super) fn owned_journal(home: &Path, owner: &Meta, id: &str) -> Result<PathBuf> {
    if id.is_empty() || id.contains('/') {
        return Err("Invalid Antigravity conversation ID".into());
    }
    let profile = match owner.provider.as_str() {
        "antigravity" => "agy",
        profile => profile,
    };
    let mut root = home
        .join(".gemini")
        .join(crate::provider::agy_directory(profile));
    if profile == "agy2"
        && !root.is_dir()
        && let Some(archive) = secondary_archive(home)
    {
        root = archive;
    }
    if !root
        .join("conversations")
        .join(format!("{id}.db"))
        .is_file()
    {
        let mut items = BTreeMap::new();
        summaries(
            &root.join("conversation_summaries.db"),
            &mut items,
            Some(id),
        )?;
        if !items.contains_key(id) {
            return Err("Antigravity conversation not found".into());
        }
    }
    Ok(root)
}

pub(super) fn accounts(
    store: &mut Store,
    home: &Path,
    path: Option<&Path>,
    explicit: bool,
) -> Result<Vec<Account>> {
    let (root, single) = location(home, path);
    let mut out = Vec::new();
    if let Some(account) = collect(root, single, &mut store.report, false)? {
        out.push(account);
    }
    let base = path.unwrap_or(home);
    let mut roots = Vec::new();
    for dir in std::iter::once(base.join(".gemini")).chain(path.map(Path::to_owned)) {
        if !dir.is_dir() || dir.ends_with("conversations") {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                store.report.error(dir.display(), e);
                continue;
            }
        };
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let root = entry.path();
                    if let Some(slot) = secondary(&root)
                        && root.is_dir()
                    {
                        roots.push((root, slot));
                    }
                }
                Err(e) => store.report.error(dir.display(), e),
            }
        }
    }
    if path.is_none()
        && !roots.iter().any(|(_, slot)| slot == "agy2")
        && let Some(root) = secondary_archive(home)
    {
        roots.push((root, "agy2".into()));
    }
    roots.sort_unstable();
    for (root, slot) in roots {
        let Some(mut account) = collect(root, None, &mut store.report, false)? else {
            continue;
        };
        for prior in &mut out {
            account.items.retain(|id, item| {
                let Some(other) = prior.items.get(id) else {
                    return true;
                };
                let preferred = store
                    .meta
                    .get(&format!("agy:{id}"))
                    .is_some_and(|m| m.provider == slot);
                if (item.file.is_some(), item.updated, item.running, preferred)
                    > (other.file.is_some(), other.updated, other.running, false)
                {
                    prior.items.remove(id);
                    true
                } else {
                    false
                }
            });
        }
        out.push(account);
    }
    if explicit && out.is_empty() {
        store
            .report
            .error(base.display(), "Antigravity conversation store not found");
    }
    if store.desktop || out.len() > 1 {
        out.retain(|account| !account.items.is_empty());
    }
    Ok(out)
}

fn collect(
    root: PathBuf,
    single: Option<PathBuf>,
    report: &mut Report,
    explicit: bool,
) -> Result<Option<Account>> {
    let dir = root.join("conversations");
    let summary = root.join("conversation_summaries.db");
    if !dir.is_dir()
        && !summary.is_file()
        && single
            .as_ref()
            .is_none_or(|p| p.extension().is_none_or(|x| x != "db"))
    {
        if explicit {
            report.error(root.display(), "AGY conversation store not found");
        }
        return Ok(None);
    }
    let mut items = BTreeMap::new();
    if summary.is_file()
        && let Err(e) = summaries(
            &summary,
            &mut items,
            single
                .as_deref()
                .and_then(Path::file_stem)
                .and_then(|s| s.to_str()),
        )
    {
        report.error(summary.display(), e);
    }
    if let Some(p) = &single {
        let id = p
            .file_stem()
            .and_then(|x| x.to_str())
            .ok_or("expected an AGY conversation database")?;
        items.retain(|key, _| key == id);
        items.entry(id.into()).or_default().file = Some(p.clone());
    } else if dir.is_dir() {
        walk(&dir, report, &mut |p, r| {
            if p.extension().is_some_and(|x| x == "db") {
                if let Some(id) = p.file_stem().and_then(|x| x.to_str()) {
                    items.entry(id.into()).or_default().file = Some(p.to_owned());
                } else {
                    r.error(p.display(), "invalid conversation id");
                }
            }
        });
    }
    if root.file_name().is_some_and(|s| s == "antigravity-cli-2") {
        for (id, item) in &mut items {
            let shared = journal_path(&root, id);
            if shared.is_file() {
                item.file = Some(shared);
            }
        }
    }
    Ok(Some(Account {
        root,
        items,
        single: single.is_some(),
    }))
}

pub(super) fn journal_path(root: &Path, id: &str) -> PathBuf {
    let path = Path::new("conversations").join(format!("{id}.db"));
    let local = root.join(&path);
    if root.file_name().is_some_and(|s| s == "antigravity-cli-2") {
        let shared = root.with_file_name("antigravity-cli").join(path);
        if shared.is_file() && (!local.is_file() || crate::provider::agy2_shared()) {
            return shared;
        }
    }
    local
}

pub(super) fn one(root: &Path, id: &str) -> Result<Account> {
    let mut report = Report::default();
    let file = root.join("conversations").join(format!("{id}.db"));
    let account = collect(root.into(), Some(file), &mut report, true)?
        .ok_or("AGY conversation store missing")?;
    if let Some(e) = report.errors.first() {
        return Err(text(e, "reason").to_owned().into());
    }
    Ok(account)
}

pub(super) fn run(store: &mut Store, home: &Path, account: Account) -> Result<()> {
    let Account {
        root,
        mut items,
        single,
    } = account;
    let discover = items.is_empty();
    let shared = root == home.join(".gemini/antigravity-cli-2")
        && items
            .values()
            .any(|c| c.file.as_ref().is_some_and(|f| !f.starts_with(&root)));
    if shared
        && items
            .values()
            .any(|c| c.file.as_ref().is_some_and(|f| f.starts_with(&root)))
    {
        let local = items
            .extract_if(.., |_, c| {
                c.file.as_ref().is_some_and(|f| f.starts_with(&root))
            })
            .collect();
        run(
            store,
            home,
            Account {
                root: root.clone(),
                items: local,
                single,
            },
        )?;
    }
    let profile = (root.clone(), shared);
    if !single
        && let Err(e) = store
            .readers
            .client(home, &profile)
            .and_then(|client| client.list(&store.db, &mut items, discover))
    {
        store.report.error(root.display(), e);
    }
    if items.is_empty() {
        store
            .report
            .error(root.display(), "No AGY conversations found");
        return Ok(());
    }
    // ACP replays the whole transcript over stdio. Stage on disk so a slow load
    // doesn't hold the writer lock or buffer the entire conversation in RAM.
    store.db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS replay(kind TEXT,body TEXT,data TEXT,time INTEGER);
         CREATE TEMP TABLE IF NOT EXISTS replay_usage(data TEXT,time INTEGER)",
    )?;
    let total = items.len();
    for (n, (id, mut item)) in items.into_iter().enumerate() {
        store.progress("agy", n + 1, total)?;
        let key = format!("agy:{}:{id}", root.display());
        let stamp = match signature(&item) {
            Ok(s) => s,
            Err(e) => {
                store.report.error(&key, e);
                continue;
            }
        };
        if store.unchanged(&key, &stamp)? {
            continue;
        }
        let meta = store.meta.get(&format!("agy:{id}"));
        if store.db.prepare_cached("SELECT 1 FROM agents a WHERE source='agy' AND external_id=? AND
            (state!='idle' OR EXISTS(SELECT 1 FROM inbox WHERE agent=a.id) OR EXISTS(SELECT 1 FROM import_moves WHERE agent=a.id))")?.exists([&id])? {
            store.report.unchanged+=1;
            continue;
        }
        if item.running || (!single && meta.is_some_and(|m| m.status == "running")) {
            store.report.error(
                &key,
                "Antigravity session active. Import after it stops or use Live & recent.",
            );
            continue;
        }
        if item.cwd.is_empty()
            && let Some(m) = meta
        {
            item.cwd.clone_from(&m.cwd);
        }
        if item.updated == 0 {
            item.updated = item
                .file
                .as_deref()
                .map_or_else(|| modified(&root), modified);
        }
        let mut replay = Replay::default();
        if item.steps != Some(0) {
            let load = {
                let client = store.readers.client(home, &profile)?;
                let cwd = if Path::new(&item.cwd).is_dir() {
                    Path::new(&item.cwd)
                } else {
                    home
                };
                let tx = store.db.unchecked_transaction()?;
                tx.execute("DELETE FROM replay", [])?;
                let result = client.load(&id, cwd, |update| {
                    let before = replay.events;
                    replay.update(&tx, update)?;
                    if single && replay.events != before && replay.events.is_multiple_of(250) {
                        control::progress(format!(
                            "Reading {} events · {}",
                            replay.events, item.title
                        ));
                    }
                    Ok(())
                });
                if result.is_ok() {
                    tx.commit()?;
                } else {
                    store.readers.0.remove(&profile);
                }
                result
            };
            match load {
                Ok(result) if replay.events > 0 => {
                    let current = text(&result["models"], "currentModelId");
                    if !current.is_empty() {
                        replay.model = current.to_owned();
                    }
                }
                Ok(_) => {
                    store.report.error(
                        &key,
                        "ACP returned no transcript for a nonempty or unindexed session",
                    );
                    continue;
                }
                Err(e) => {
                    if e.is::<rusqlite::Error>() {
                        return Err(e);
                    }
                    store.report.error(&key, e);
                    continue;
                }
            }
        }
        let usage = if let Some(path) = &item.file {
            let tx = store.db.unchecked_transaction()?;
            tx.execute("DELETE FROM replay_usage", [])?;
            let usage =
                crate::desktop::agy_usage::collect(path, i64::MAX, |time, model, counts| {
                    let usage = crate::desktop::agy_usage::usage(model, counts);
                    let data = json!({"source":"agy","model":model,"usage":usage});
                    tx.prepare_cached("INSERT INTO replay_usage VALUES(?,?)")?
                        .execute(params![data.to_string(), time])?;
                    Ok(())
                })?;
            tx.commit()?;
            usage
        } else {
            None
        };
        let tx = store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let created = replay.created.unwrap_or(item.updated);
        let mut session = match Session::start(&tx, "agy", &id, &item.cwd, created) {
            Ok(session) => session,
            Err(e) if !e.is::<rusqlite::Error>() => {
                store.report.error(&key, e);
                continue;
            }
            Err(e) => return Err(e),
        };
        session.updated = item.updated;
        session.title = if !item.title.is_empty() {
            item.title
        } else if !replay.title.is_empty() {
            replay.title
        } else {
            item.agent
        };
        if !item.parent.is_empty() {
            session.parent = format!("agy:{}", item.parent);
        }
        if !replay.model.is_empty() {
            session.model = replay.model;
        }
        if item.steps != Some(0) {
            session.events=tx.prepare_cached("INSERT INTO events(agent,kind,body,data,time,key) SELECT ?1,kind,body,data,coalesce(time,?2),'i:'||?1||':agy:'||rowid FROM replay WHERE true ORDER BY rowid ON CONFLICT(key) DO NOTHING")?.execute(params![session.id,item.updated])? as u64;
        }
        if item.file.is_some() {
            // ACP transcript chunks and billable steps have no shared ordinal.
            session.events += tx
                .prepare_cached(
                    "INSERT INTO events(agent,kind,body,time,data,key)
                 SELECT ?1,'import_usage','',coalesce(time,?2),data,'i:'||?1||':agy:call:'||rowid
                 FROM replay_usage WHERE true ORDER BY rowid
                 ON CONFLICT(key) DO UPDATE SET time=excluded.time,data=excluded.data
                 WHERE time<>excluded.time OR data IS NOT excluded.data",
                )?
                .execute(params![session.id, item.updated])? as u64;
        }
        if let Some(usage) = usage {
            let data =
                json!({"source":"agy","auxiliary":true,"model":usage["model"],"usage":usage});
            tx.prepare_cached(
                "INSERT INTO events(agent,kind,body,time,data,key)
              VALUES(?1,'import_usage','',?2,?3,'i:'||?1||':agy:usage')
              ON CONFLICT(key) DO UPDATE SET time=excluded.time,data=excluded.data",
            )?
            .execute(params![session.id, item.updated, data.to_string()])?;
        }
        remember(&tx, &key, &stamp)?;
        let count = session.finish(&tx, "")?;
        tx.commit()?;
        store.report.events += count;
        store.report.sessions += 1;
    }
    Ok(())
}

pub(super) fn preview(root: &Path, id: &str, req: &Value) -> Result<Value> {
    let before = req["before"].as_i64().unwrap_or(i64::MAX);
    let after = req["after"].as_i64();
    // Loading an ACP session can take ownership; preview the provider's read-only message index.
    let db = Connection::open_with_flags(
        root.join("conversation_summaries.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let order = if after.is_some() {
        "chunk_last_step>=?2 ORDER BY chunk_first_step"
    } else {
        "chunk_first_step<?2 ORDER BY chunk_first_step DESC"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT cast(user_step_byte_offsets AS TEXT),user_body,
        cast(agent_step_byte_offsets AS TEXT),agent_body FROM conversations_fts
        WHERE conversation_id=?1 AND {order}",
    ))?;
    let mut chunks = stmt.query(params![id, after.unwrap_or(before)])?;
    let mut events = BTreeMap::new();
    while let Some(row) = chunks.next()? {
        for (i, kind) in [(0, "user"), (2, "assistant")] {
            let body = row.get_ref(i + 1)?.as_str()?;
            if body.is_empty() {
                continue;
            }
            let offsets: Vec<(i64, usize)> = serde_json::from_str(row.get_ref(i)?.as_str()?)?;
            let mut end = body.len();
            for (step, start) in offsets.into_iter().rev() {
                let text = body
                    .get(start..end)
                    .ok_or("Invalid Antigravity message offsets")?
                    .trim_end_matches('\n');
                if step + 1 < before && step + 1 > after.unwrap_or_default() && !text.is_empty() {
                    events.insert(step + 1, json!({"seq":step + 1,"kind":kind,"body":text}));
                }
                end = start;
            }
        }
        if events.len() > 100 {
            break;
        }
    }
    if before == i64::MAX && after.is_none() && events.is_empty() {
        return Err("Antigravity has no indexed messages for this conversation".into());
    }
    let older = after.is_some() || events.len() > 100;
    let newer = if after.is_some() {
        events.len() > 100
    } else {
        before != i64::MAX
    };
    let skip = if after.is_some() {
        0
    } else {
        events.len().saturating_sub(100)
    };
    Ok(
        json!({"more":older,"older":older,"newer":newer,"events":events.into_values().skip(skip).take(100).collect::<Vec<_>>()}),
    )
}

#[derive(Default)]
struct Replay {
    events: usize,
    title: String,
    created: Option<i64>,
    model: String,
}
impl Replay {
    fn update(&mut self, db: &Connection, v: &Value) -> Result<()> {
        let kind = text(v, "sessionUpdate");
        let content = &v["content"];
        let time = timestamp(db, &v["timestamp"])?.or(timestamp(db, &v["_meta"]["timestamp"])?);
        let mut insert = |kind: &str, body: &str, data: &Value| -> Result<()> {
            if let Some(t) = time {
                self.created = Some(self.created.map_or(t, |old| old.min(t)));
            }
            if kind == "user" && self.title.is_empty() {
                self.title = title(body);
            }
            db.prepare_cached("INSERT INTO replay VALUES(?,?,?,?)")?
                .execute(params![kind, body, data.to_string(), time])?;
            self.events += 1;
            Ok(())
        };
        match kind {
            "user_message_chunk" | "agent_message_chunk" => {
                let role = if kind == "user_message_chunk" {
                    "user"
                } else {
                    "assistant"
                };
                let mut data = json!({"sessionUpdate":kind});
                if text(content, "type") != "text" {
                    data["content"] = content.clone();
                }
                insert(role, text(content, "text"), &data)?;
            }
            "tool_call" | "tool_call_update" => {
                let name = text(v, "title");
                let data = json!({"toolCallId":v["toolCallId"],"toolName":name,"kind":v["kind"],"status":v["status"]});
                let input = &v["rawInput"];
                if kind == "tool_call" || !input.is_null() {
                    if input.is_null() {
                        insert("tool_call", name, &data)?;
                    } else {
                        insert("tool_call", &format!("{name} {input}"), &data)?;
                    }
                }
                let mut out = String::new();
                if let Some(parts) = content.as_array() {
                    for part in parts {
                        if text(&part["content"], "type") == "text" {
                            out.push_str(text(&part["content"], "text"));
                        } else {
                            out.push_str(&part.to_string());
                        }
                    }
                }
                if out.is_empty() && !v["rawOutput"].is_null() {
                    if let Some(s) = v["rawOutput"].as_str() {
                        out.push_str(s);
                    } else {
                        out = v["rawOutput"].to_string();
                    }
                }
                if !out.is_empty() || matches!(text(v, "status"), "completed" | "failed") {
                    insert("tool", &out, &data)?;
                }
            }
            "current_model_update" => self.model = text(v, "currentModelId").into(),
            "session_info_update" if !text(v, "title").is_empty() => {
                self.title = text(v, "title").into()
            }
            "plan" => insert(
                "plan",
                &v["entries"].to_string(),
                &json!({"sessionUpdate":kind}),
            )?,
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Readers(HashMap<(PathBuf, bool), Acp>);

impl Readers {
    fn client(&mut self, home: &Path, profile: &(PathBuf, bool)) -> Result<&mut Acp> {
        Ok(match self.0.entry(profile.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(Acp::start(home, &profile.0, profile.1)?)
            }
        })
    }
}

struct Acp {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    serial: u64,
    close: bool,
    buffer: Vec<u8>,
}
impl Acp {
    fn start(home: &Path, root: &Path, shared: bool) -> Result<Self> {
        let mut cmd = if shared {
            if !crate::provider::agy2_shared() {
                return Err("Shared Antigravity journal requires the agy2 launcher".into());
            }
            crate::provider::agy_command("agy2")
        } else {
            Command::new("agy")
        };
        cmd.args([
            "acp",
            "--stdio",
            "--disable-telemetry",
            "--include-default-customizations=false",
        ]);
        if !shared && root != home.join(".gemini/antigravity-cli") {
            let parent = root.parent().ok_or("invalid AGY application directory")?;
            cmd.arg("--gemini-dir")
                .arg(parent.strip_prefix(home).unwrap_or(parent))
                .arg("--app-data-dir")
                .arg(root.file_name().unwrap());
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start agy acp: {e}"))?;
        let mut client = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            serial: 0,
            close: false,
            buffer: Vec::new(),
        };
        let result=client.request("initialize",json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"ply","version":env!("CARGO_PKG_VERSION")}}),|_|Ok(()))?;
        let caps = &result["agentCapabilities"];
        client.close = caps["sessionCapabilities"].get("close").is_some();
        Ok(client)
    }
    fn list(
        &mut self,
        db: &Connection,
        items: &mut BTreeMap<String, Conversation>,
        all: bool,
    ) -> Result<()> {
        let mut params = json!({});
        let mut cursors = HashSet::new();
        loop {
            let v = self.request("session/list", params, |_| Ok(()))?;
            for row in v["sessions"]
                .as_array()
                .ok_or("ACP session/list missing sessions")?
            {
                let id = text(row, "sessionId");
                if id.is_empty() || (!all && !items.contains_key(id)) {
                    continue;
                }
                let item = items.entry(id.into()).or_default();
                if !text(row, "title").is_empty() {
                    item.title = text(row, "title").into();
                }
                if !text(row, "cwd").is_empty() {
                    item.cwd = text(row, "cwd").into();
                }
                item.updated = item
                    .updated
                    .max(timestamp(db, &row["updatedAt"])?.unwrap_or_default());
                if item.parent.is_empty() {
                    item.parent = text(row, "parentSessionId").into();
                }
            }
            let cursor = text(&v, "nextCursor");
            if cursor.is_empty() {
                return Ok(());
            }
            if !cursors.insert(cursor.to_owned()) {
                return Err("repeated ACP session/list cursor".into());
            }
            params = json!({"cursor":cursor});
        }
    }
    fn load(
        &mut self,
        id: &str,
        cwd: &Path,
        mut update: impl FnMut(&Value) -> Result<()>,
    ) -> Result<Value> {
        let result = self.request(
            "session/load",
            json!({"sessionId":id,"cwd":cwd,"mcpServers":[]}),
            |p| {
                if text(p, "sessionId") == id {
                    update(&p["update"])?;
                }
                Ok(())
            },
        )?;
        if self.close {
            self.request("session/close", json!({"sessionId":id}), |_| Ok(()))?;
        }
        Ok(result)
    }
    fn request(
        &mut self,
        method: &str,
        params: Value,
        mut update: impl FnMut(&Value) -> Result<()>,
    ) -> Result<Value> {
        self.serial += 1;
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc":"2.0","id":self.serial,"method":method,"params":params})
        )?;
        loop {
            self.buffer.clear();
            loop {
                if self.output.buffer().is_empty() {
                    let mut pipe = libc::pollfd {
                        fd: self.output.get_ref().as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    match unsafe { libc::poll(&mut pipe, 1, 60_000) } {
                        0 => return Err(format!("agy ACP timed out during {method}").into()),
                        -1 => return Err(std::io::Error::last_os_error().into()),
                        _ => (),
                    }
                }
                let bytes = self.output.fill_buf()?;
                if bytes.is_empty() {
                    return Err(format!("agy acp ended during {method}").into());
                }
                let n = bytes
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |i| i + 1);
                self.buffer.extend_from_slice(&bytes[..n]);
                self.output.consume(n);
                if self.buffer.last() == Some(&b'\n') {
                    break;
                }
            }
            let mut v: Value = serde_json::from_slice(&self.buffer)?;
            if let Some(m) = v["method"].as_str() {
                if m == "session/update" {
                    update(&v["params"])?;
                }
                if let Some(id) = v.get("id") {
                    writeln!(
                        self.input,
                        "{}",
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"read-only import"}})
                    )?;
                }
            } else if v["id"].as_u64() == Some(self.serial) {
                if let Some(err) = v.get("error") {
                    let code = err["code"].as_i64().unwrap_or_default();
                    let reason = if code == -32000 {
                        "; check agy login"
                    } else {
                        ""
                    };
                    return Err(format!("agy ACP {method} failed (code {code}{reason})").into());
                }
                return Ok(v["result"].take());
            }
        }
    }
}
impl Drop for Acp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
