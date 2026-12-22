mod agy;
mod archive;
mod catalog;
mod control;
mod native;
mod omp;
mod paseo;
mod spend;
mod t3;

pub(crate) use control::{continue_children, request};

use crate::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

const SOURCES: &[&str] = &["omp", "claude", "codex", "agy", "agy2", "t3", "paseo"];
const PROVIDERS: &[&str] = &["omp", "claude", "codex", "agy", "t3", "paseo"];

pub(crate) fn roots(path: Option<&Path>) -> Result<(PathBuf, PathBuf)> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME missing")?);
    let root = path.unwrap_or(&home);
    let paseo = env::var_os("PASEO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if root.join("paseo").is_dir() {
                root.join("paseo")
            } else {
                root.join(".paseo")
            }
        });
    Ok((home, paseo))
}

pub fn run(args: &[String]) -> Result<Value> {
    if let [source, flag, rest @ ..] = args
        && source == "paseo"
        && flag == "--agent"
    {
        let [id] = rest else {
            return Err("usage: ply import paseo --agent ID".into());
        };
        return paseo::import_agent(id);
    }
    let known = |s: &str| s == "all" || SOURCES.contains(&s);
    let (source, path) = match args {
        [] => ("all", None),
        [s] if known(s) => (s.as_str(), None),
        [p] if Path::new(p).exists() => ("all", Some(p)),
        [s, p] if known(s) => (s.as_str(), Some(p)),
        _ => {
            return Err("usage: ply import [omp|claude|codex|agy|t3|paseo|all] [PATH]".into());
        }
    };
    let path = path.map(fs::canonicalize).transpose()?;
    let source = if source == "agy2" { "agy" } else { source };
    let selected = if source == "all" {
        PROVIDERS
    } else {
        &[source]
    };
    history(selected, path.as_deref(), false)
}

fn history(selected: &[&str], path: Option<&Path>, desktop: bool) -> Result<Value> {
    let (home, paseo) = roots(path)?;
    let _lock = import_lock()?;
    space()?;
    let mut store = Store::open()?;
    store.desktop = desktop;
    store.paseo(&paseo.join("agents"));
    let paseo_selected = selected.contains(&"paseo");
    let explicit = !desktop && selected.len() == 1 && !paseo_selected;
    let include = |source: &'static str| {
        selected.contains(&source)
            || (paseo_selected
                && store.meta.keys().any(|key| {
                    key.split_once(':')
                        .is_some_and(|(p, _)| p == catalog::provider(source))
                }))
    };
    let providers: Vec<_> = PROVIDERS
        .iter()
        .copied()
        .filter(|s| *s != "paseo" && include(s))
        .collect();
    let mut result = json!({"omissions":std::mem::take(&mut store.report.errors)});
    if desktop {
        control::errors(&result["omissions"]);
    }
    let mut imported = 0;
    for source in providers {
        store.paseo_only = !selected.contains(&source);
        store.progress(source, 0, 0)?;
        match source {
            "omp" => omp::run(&mut store, &home, &paseo, path)?,
            "claude" | "codex" => native::run(&mut store, source, &home, path, explicit)?,
            "t3" => t3::run(&mut store, &home, path, explicit, selected)?,
            "agy" => {
                for mut account in agy::accounts(&mut store, &home, path, explicit)? {
                    if store.paseo_only {
                        account
                            .items
                            .retain(|id, _| store.meta.contains_key(&format!("agy:{id}")));
                        if account.items.is_empty() {
                            continue;
                        }
                    }
                    agy::run(&mut store, &home, account)?;
                }
            }
            _ => unreachable!(),
        }
        if desktop {
            control::report(&mut store.report);
        }
        let report = std::mem::take(&mut store.report);
        imported += report.sessions;
        result[source] = report.value();
    }
    if paseo_selected || !desktop {
        store.apply_meta()?;
    }
    store.link()?;
    result["unresolved_parents"] = json!(store.report.errors);
    if desktop {
        control::errors(&result["unresolved_parents"]);
        control::progress(format!("Imported {imported} sessions"));
    }
    Ok(result)
}

fn lock_file() -> Result<fs::File> {
    Ok(fs::File::create(crate::home().join("import.lock"))?)
}

fn import_lock() -> Result<fs::File> {
    let file = lock_file()?;
    file.try_lock()
        .map_err(|_| "Another import is in progress")?;
    Ok(file)
}

fn space() -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(crate::home().as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stat = unsafe { stat.assume_init() };
    let block = stat.f_frsize as u128;
    let reserve = (stat.f_blocks as u128 * block / 20).max(2 * 1024 * 1024 * 1024);
    if stat.f_bavail as u128 * block < reserve {
        return Err(
            "Import stopped to keep 5% of the disk (at least 2 GiB) free. Free space and retry."
                .into(),
        );
    }
    Ok(())
}

#[derive(Default)]
struct Report {
    sessions: u64,
    events: u64,
    unchanged: u64,
    errors: Vec<Value>,
    reported: usize,
}
impl Report {
    fn error(&mut self, location: impl std::fmt::Display, reason: impl std::fmt::Display) {
        self.errors
            .push(json!({"source":location.to_string(),"reason":reason.to_string()}));
    }
    fn value(self) -> Value {
        json!({"sessions": self.sessions,"events":self.events,"unchanged_sources":self.unchanged,"omissions":self.errors})
    }
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn stamp(p: &Path) -> Result<String> {
    let m = p.metadata()?;
    Ok(format!(
        "{}:{}",
        m.len(),
        m.modified()?.duration_since(UNIX_EPOCH)?.as_nanos()
    ))
}
fn modified(p: &Path) -> i64 {
    p.metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|d| d.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}
fn timestamp(db: &Connection, v: &Value) -> Result<Option<i64>> {
    if let Some(t) = v.as_i64() {
        return Ok(Some(if t < 10_000_000_000 { t * 1000 } else { t }));
    }
    let Some(s) = v.as_str() else { return Ok(None) };
    Ok(db
        .prepare_cached("SELECT CAST(round((julianday(?1)-2440587.5)*86400000) AS INTEGER)")?
        .query_row([s], |r| r.get(0))?)
}
fn title(s: &str) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('<') && !l.starts_with("```"))
        .unwrap_or_default();
    line.chars().take(100).collect()
}
fn model(s: &str) -> &'static str {
    let s = s.to_ascii_lowercase();
    if s.contains("neon") || s.contains("gemini") {
        "neon"
    } else if s.contains("opus") || s.contains("haiku") {
        "opus"
    } else if s.contains("sonnet") {
        "sonnet"
    } else if s.contains("fable") {
        "fable"
    } else if s.contains("sol") || s.contains("terra") {
        "sol"
    } else {
        "astra"
    }
}
fn effort(s: &str) -> &'static str {
    match s {
        "auto" => "auto",
        "low" | "minimal" | "none" | "off" => "low",
        "medium" => "medium",
        "xhigh" | "max" | "ultrathink" => "xhigh",
        _ => "high",
    }
}

fn walk(root: &Path, report: &mut Report, visit: &mut impl FnMut(&Path, &mut Report)) {
    let entries = match fs::read_dir(root) {
        Ok(e) => e,
        Err(e) => {
            report.error(root.display(), e);
            return;
        }
    };
    for item in entries {
        match item.and_then(|e| Ok((e.path(), e.file_type()?))) {
            Ok((p, t)) if t.is_dir() => walk(&p, report, visit),
            Ok((p, t)) if t.is_file() => visit(&p, report),
            Ok(_) => {}
            Err(e) => report.error(root.display(), e),
        }
    }
}

#[derive(Default)]
struct Meta {
    id: String,
    parent: String,
    title: String,
    model: String,
    effort: String,
    cwd: String,
    created: Value,
    provider: String,
    cost_usd: Option<f64>,
    key: String,
    handle: String,
    path: PathBuf,
    status: String,
    archived: bool,
    updated: i64,
}
struct Store {
    db: Connection,
    meta: Arc<HashMap<String, Arc<Meta>>>,
    paseo_only: bool,
    duplicates: HashSet<String>,
    report: Report,
    desktop: bool,
    readers: agy::Readers,
    last_yield: Instant,
}
impl Store {
    fn open() -> Result<Self> {
        let db = crate::db()?;
        // The CLI can open homes created by a previous version without starting the daemon.
        db.execute_batch(include_str!("schema.sql"))?;
        Self::new(db)
    }

    fn new(db: Connection) -> Result<Self> {
        db.execute_batch("PRAGMA temp_store=FILE")?;
        Ok(Self {
            db,
            meta: Arc::default(),
            paseo_only: false,
            duplicates: HashSet::new(),
            report: Report::default(),
            desktop: false,
            readers: agy::Readers::default(),
            last_yield: Instant::now(),
        })
    }

    fn scratch() -> Result<Self> {
        let db = Connection::open("")?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch("DROP TRIGGER index_event; PRAGMA synchronous=OFF")?;
        Self::new(db)
    }

    fn owner(&self, source: &str, external: &str, path: &Path) -> Option<&Arc<Meta>> {
        self.meta
            .get(&format!("{source}:{external}"))
            .or_else(|| self.meta.get(&format!("{source}:{}", path.display())))
    }

    fn parse(&mut self, large: bool, load: impl FnOnce(&mut Store) -> Result<()>) -> Result<()> {
        // Leave a full busy-handler interval between bursts of atomic journal commits.
        if self.last_yield.elapsed() >= Duration::from_millis(200) {
            std::thread::sleep(Duration::from_millis(20));
            self.last_yield = Instant::now();
        }
        if !large {
            return load(self);
        }
        // Keep decompression, parsing and branch reconstruction outside the daemon's writer lock.
        let mut scratch = Self::scratch()?;
        if self.paseo_only {
            scratch.meta = self.meta.clone();
            scratch.paseo_only = true;
        }
        load(&mut scratch)?;
        self.report.errors.append(&mut scratch.report.errors);
        if scratch.report.sessions == 0 {
            return Ok(());
        }
        let (staged, source, external): (String, String, String) =
            scratch
                .db
                .query_row("SELECT id,source,external_id FROM agents", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        let existing: Option<String> = self
            .db
            .query_row(
                "SELECT id FROM agents WHERE source=? AND external_id=?",
                params![source, external],
                |r| r.get(0),
            )
            .optional()?;
        self.report.events += control::publish(&mut scratch.db, &staged, existing.as_deref())?;
        self.report.sessions += 1;
        Ok(())
    }

    fn progress(&mut self, source: &str, n: usize, total: usize) -> Result<()> {
        space()?;
        if self.desktop {
            control::report(&mut self.report);
            let name = catalog::name(source);
            control::progress(if total == 0 {
                format!("Reading {name}…")
            } else {
                format!("Importing {name} · {n} of {total}")
            });
        }
        Ok(())
    }

    fn unchanged(&mut self, p: &str, s: &str) -> Result<bool> {
        let found = self
            .db
            .prepare_cached("SELECT 1 FROM import_files WHERE path=? AND stamp=?")?
            .exists([p, s])?;
        if found {
            self.report.unchanged += 1;
        }
        Ok(found)
    }
    fn link(&mut self) -> Result<()> {
        // A detached child retains its creator. Only accept proposed edges
        // reachable from a root in the combined existing + imported forest.
        self.db.execute_batch(
            "WITH RECURSIVE
             proposed(id,parent) AS MATERIALIZED (
               SELECT a.id,r.agent FROM import_parents p
               JOIN import_refs r ON r.ref=p.ref
               JOIN agents a ON a.id=p.agent
               WHERE a.parent IS NULL AND a.creator IS NULL
             ),
             forest(id,parent) AS MATERIALIZED (
               SELECT a.id,coalesce(a.parent,p.parent) FROM agents a
               LEFT JOIN proposed p ON p.id=a.id
             ),
             rooted(id) AS (
               SELECT id FROM forest WHERE parent IS NULL
               UNION ALL
               SELECT f.id FROM rooted r JOIN forest f ON f.parent=r.id
             )
             UPDATE agents AS a SET parent=p.parent,creator=p.parent
             FROM proposed p JOIN rooted r ON r.id=p.id WHERE a.id=p.id;",
        )?;
        let mut stmt=self.db.prepare("SELECT a.source,a.external_id,p.ref FROM import_parents p JOIN agents a ON a.id=p.agent WHERE a.parent IS NULL AND a.creator IS NULL")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            self.report.errors.push(json!({"source":row.get::<_,String>(0)?,"external_id":row.get::<_,String>(1)?,"parent":row.get::<_,String>(2)?}));
        }
        Ok(())
    }
}
fn available(db: &Connection, agent: &str) -> Result<()> {
    // +key keeps SQLite on the agent index; the key index walks every unkeyed event.
    if db
        .prepare_cached(
            "SELECT 1 FROM agents WHERE id=?1 AND (state!='idle'
        OR EXISTS(SELECT 1 FROM inbox WHERE agent=?1)
        OR EXISTS(SELECT 1 FROM import_moves WHERE agent=?1)
        OR EXISTS(SELECT 1 FROM events WHERE agent=?1 AND +key IS NULL))",
        )?
        .exists([agent])?
    {
        return Err("Session already continued or active in Ply".into());
    }
    Ok(())
}

fn remember(db: &Connection, path: &str, s: &str) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO import_files VALUES(?,?)")?
        .execute([path, s])?;
    Ok(())
}

struct Session<'a> {
    id: String,
    external: &'a str,
    source: &'static str,
    cwd: String,
    title: String,
    model: String,
    effort: String,
    created: i64,
    updated: i64,
    parent: String,
    events: u64,
}
impl<'a> Session<'a> {
    fn start(
        db: &Connection,
        source: &'static str,
        external: &'a str,
        cwd: &str,
        created: i64,
    ) -> Result<Self> {
        let existing: Option<String> = db
            .prepare_cached("SELECT id FROM agents WHERE source=? AND external_id=?")?
            .query_row([source, external], |r| r.get(0))
            .optional()?;
        let id = if let Some(id) = existing {
            available(db, &id)?;
            id
        } else {
            let id = crate::id();
            db.prepare_cached("INSERT INTO agents(id,title,title_source,cwd,model,effort,source,external_id,created,updated) VALUES(?,'','import',?,'','',?,?,?,?)")?.execute(params![id,cwd,source,external,created,created])?;
            id
        };
        Ok(Self {
            id,
            source,
            external,
            cwd: cwd.into(),
            created,
            updated: created,
            title: String::new(),
            model: if source == "agy" { "neon" } else { "astra" }.into(),
            effort: "high".into(),
            parent: String::new(),
            events: 0,
        })
    }
    fn event(
        &mut self,
        db: &Connection,
        key: &str,
        kind: &str,
        body: &str,
        data: &Value,
        time: i64,
    ) -> Result<()> {
        self.updated = self.updated.max(time);
        if self.title.is_empty() && kind == "user" {
            self.title = title(body);
        }
        self.events +=
            db.prepare_cached(
                "INSERT INTO events(agent,kind,body,data,time,key) VALUES(?,?,?,?,?,?)
                 ON CONFLICT(key) DO UPDATE SET body=excluded.body,data=excluded.data
                 WHERE kind=excluded.kind AND (body<>excluded.body OR data IS NOT excluded.data)
                 AND (kind IN ('compaction','import_usage','assistant') OR
                      json_array_length(excluded.data,'$.attachments') > coalesce(json_array_length(data,'$.attachments'),0))",
            )?
            .execute(params![self.id, kind, body, data.to_string(), time, key])? as u64;
        Ok(())
    }
    fn reference(&self, db: &Connection, key: &str) -> Result<()> {
        db.prepare_cached("INSERT OR REPLACE INTO import_refs VALUES(?,?)")?
            .execute([key, &self.id])?;
        Ok(())
    }
    fn finish(mut self, db: &Connection, path: &str) -> Result<u64> {
        if self.title.is_empty() {
            let project = Path::new(&self.cwd)
                .file_name()
                .and_then(|x| x.to_str())
                .unwrap_or("workspace");
            self.title = format!(
                "{} · {project} · {}",
                self.source,
                self.external.chars().take(12).collect::<String>()
            );
        }
        if self.cwd.is_empty() {
            self.cwd = env::current_dir()?.to_string_lossy().into_owned();
        }
        self.reference(db, &format!("{}:{}", self.source, self.external))?;
        if !path.is_empty() {
            self.reference(db, &format!("{}:{path}", self.source))?;
        }
        if !self.parent.is_empty() {
            db.prepare_cached("INSERT OR REPLACE INTO import_parents VALUES(?,?)")?
                .execute([&self.id, &self.parent])?;
        }
        db.prepare_cached("UPDATE agents SET title=CASE WHEN title_source='import' THEN ? ELSE title END,cwd=CASE WHEN updated<=? THEN ? ELSE cwd END,model=CASE WHEN updated<=? THEN ? ELSE model END,effort=CASE WHEN updated<=? THEN ? ELSE effort END,created=min(created,?),updated=max(updated,?) WHERE id=?")?.execute(params![self.title,self.updated,self.cwd,self.updated,model(&self.model),self.updated,effort(&self.effort),self.created,self.updated,self.id])?;
        Ok(self.events)
    }
}
