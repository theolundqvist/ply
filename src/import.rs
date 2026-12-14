mod agy;
mod archive;
mod omp;

use crate::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub fn run(args: &[String]) -> Result<Value> {
    let (source, path) = match args {
        [] => ("all", None),
        [s] if matches!(s.as_str(), "omp" | "agy" | "all") => (s.as_str(), None),
        [p] if Path::new(p).exists() => ("all", Some(p)),
        [s, p] if matches!(s.as_str(), "omp" | "agy" | "all") => (s.as_str(), Some(p)),
        _ => return Err("usage: plywake import [omp|agy|all] [PATH]".into()),
    };
    let path = path.map(fs::canonicalize).transpose()?;
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME missing")?);
    let paseo = env::var_os("PASEO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let root = path.as_deref().unwrap_or(&home);
            if root.join("paseo").is_dir() {
                root.join("paseo")
            } else {
                root.join(".paseo")
            }
        });
    let db = crate::db()?;
    db.execute_batch("PRAGMA temp_store=FILE;
        CREATE TABLE IF NOT EXISTS import_files(path TEXT PRIMARY KEY,stamp TEXT NOT NULL) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS import_refs(ref TEXT PRIMARY KEY,agent TEXT NOT NULL) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS import_parents(agent TEXT PRIMARY KEY,ref TEXT NOT NULL) WITHOUT ROWID;")?;
    let mut store = Store {
        db,
        meta: HashMap::new(),
        report: Report::default(),
    };
    store.paseo(&paseo.join("agents"));
    let mut result = json!({"omissions":std::mem::take(&mut store.report.errors)});
    if source != "agy" {
        omp::run(&mut store, &home, &paseo, path.as_deref())?;
        result["omp"] = std::mem::take(&mut store.report).value();
    }
    if source != "omp" {
        agy::run(&mut store, &home, path.as_deref(), source == "agy")?;
        result["agy"] = std::mem::take(&mut store.report).value();
    }
    store.link()?;
    result["unresolved_parents"] = json!(store.report.errors);
    Ok(result)
}

#[derive(Default)]
struct Report {
    sessions: u64,
    events: u64,
    unchanged: u64,
    errors: Vec<Value>,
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
    } else if s.contains("fable") || s.contains("sonnet") {
        "fable"
    } else if s.contains("sol") || s.contains("terra") {
        "sol"
    } else {
        "astra"
    }
}
fn effort(s: &str) -> &'static str {
    match s {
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
}
struct Store {
    db: Connection,
    meta: HashMap<String, Meta>,
    report: Report,
}
impl Store {
    fn paseo(&mut self, root: &Path) {
        if !root.exists() {
            return;
        }
        walk(root, &mut self.report, &mut |p, r| {
            if p.extension().is_none_or(|x| x != "json") {
                return;
            }
            let v: Value = match fs::read(p)
                .map_err(std::io::Error::other)
                .and_then(|b| serde_json::from_slice(&b).map_err(std::io::Error::other))
            {
                Ok(v) => v,
                Err(e) => {
                    r.error(p.display(), e);
                    return;
                }
            };
            let persistence = &v["persistence"];
            let plugin = &persistence["metadata"]["pluginProviderPersistence"]["data"];
            let id = text(persistence, "sessionId");
            let key = match text(&v, "provider") {
                "omp" => [text(persistence, "nativeHandle"), id]
                    .into_iter()
                    .find(|x| !x.is_empty())
                    .map(|x| format!("omp:{x}")),
                "agy" | "agy2" | "antigravity" => [
                    text(plugin, "conversationId"),
                    text(plugin, "sessionId"),
                    id,
                ]
                .into_iter()
                .find(|x| !x.is_empty())
                .map(|x| format!("agy:{x}")),
                _ => return,
            };
            let Some(key) = key else {
                r.error(p.display(), "missing provider handle");
                return;
            };
            let parent = [
                text(&v["labels"], "paseo.parent-agent-id"),
                text(&v, "parentAgentId"),
                text(&v, "creatorAgentId"),
            ]
            .into_iter()
            .find(|x| !x.is_empty())
            .unwrap_or_default();
            self.meta.insert(
                key,
                Meta {
                    id: text(&v, "id").into(),
                    parent: parent.into(),
                    title: text(&v, "title").trim().into(),
                    model: text(&v["config"], "model").into(),
                    effort: text(&v["config"], "thinkingOptionId").into(),
                    cwd: text(&v, "cwd").into(),
                    created: v["createdAt"].clone(),
                },
            );
        });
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
        self.events+=db.prepare_cached("INSERT INTO events(agent,kind,body,data,time,key) VALUES(?,?,?,?,?,?) ON CONFLICT(key) DO NOTHING")?.execute(params![self.id,kind,body,data.to_string(),time,key])? as u64;
        Ok(())
    }
    fn reference(&self, db: &Connection, key: &str) -> Result<()> {
        db.prepare_cached("INSERT OR REPLACE INTO import_refs VALUES(?,?)")?
            .execute([key, &self.id])?;
        Ok(())
    }
    fn finish(mut self, db: &Connection, path: &str, meta: Option<&Meta>) -> Result<u64> {
        if let Some(m) = meta {
            if !m.id.is_empty() {
                self.reference(db, &format!("paseo:{}", m.id))?;
            }
            if !m.parent.is_empty() {
                self.parent = format!("paseo:{}", m.parent);
            }
            if !m.title.is_empty() {
                self.title.clone_from(&m.title);
            }
            if !m.model.is_empty() {
                self.model.clone_from(&m.model);
            }
            if !m.effort.is_empty() {
                self.effort.clone_from(&m.effort);
            }
            if self.cwd.is_empty() {
                self.cwd.clone_from(&m.cwd);
            }
            if let Some(t) = timestamp(db, &m.created)? {
                self.created = self.created.min(t);
            }
        }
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
