use super::*;
use rusqlite::OpenFlags;

type Link = Option<(&'static str, String)>;

pub(super) struct Thread {
    pub id: String,
    title: String,
    cwd: String,
    model: String,
    created: String,
    updated: String,
    parent: String,
    pub native: Link,
    pub messages: bool,
}

pub(super) struct Database {
    file: PathBuf,
    journals: Option<PathBuf>,
    pub db: Connection,
}

pub(super) fn open(home: &Path, path: Option<&Path>, explicit: bool) -> Result<Option<Database>> {
    let dirs = match path {
        Some(p) if explicit && p.is_file() => vec![(p.into(), None)],
        Some(p) if explicit => ["statev2.sqlite", "state.sqlite"]
            .into_iter()
            .flat_map(|name| {
                [
                    (p.join(".t3/userdata").join(name), Some(p.to_owned())),
                    (p.join("userdata").join(name), None),
                    (p.join(name), None),
                ]
            })
            .collect(),
        path => {
            let root = match path {
                Some(root) => root.join(".t3"),
                None => env::var_os("T3CODE_HOME").map_or_else(|| home.join(".t3"), PathBuf::from),
            };
            ["statev2.sqlite", "state.sqlite"]
                .into_iter()
                .map(|name| (root.join("userdata").join(name), path.map(Path::to_owned)))
                .collect::<Vec<_>>()
        }
    };
    let Some((file, journals)) = dirs.into_iter().find(|(p, _)| p.is_file()) else {
        return Ok(None);
    };
    let db = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("BEGIN")?;
    Ok(Some(Database { file, journals, db }))
}

fn tables(db: &Connection) -> Result<HashSet<String>> {
    let mut stmt = db.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
    let names = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

fn link(driver: Option<String>, id: Option<String>, strong: bool) -> Link {
    let source = match driver.as_deref()? {
        "codex" => "codex",
        "claudeAgent" => "claude",
        _ => return None,
    };
    Some((source, id.filter(|id| strong && !id.is_empty())?))
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    map: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query_map([], map)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn messages_sql(tables: &HashSet<String>) -> Option<String> {
    let v2 = tables.contains("orchestration_v2_projection_messages");
    let mut parts = vec![];
    if v2 {
        parts.push("SELECT message_id,role,json_extract(payload_json,'$.text'),created_at,updated_at
            FROM orchestration_v2_projection_messages WHERE thread_id=?1 AND role IN('user','assistant')");
    }
    if tables.contains("projection_thread_messages") {
        parts.push(if v2 {
            "SELECT message_id,role,text,created_at,updated_at FROM projection_thread_messages m
            WHERE thread_id=?1 AND role IN('user','assistant')
            AND NOT EXISTS(SELECT 1 FROM orchestration_v2_projection_messages n WHERE n.message_id=m.message_id)"
        } else {
            "SELECT message_id,role,text,created_at,updated_at FROM projection_thread_messages
            WHERE thread_id=?1 AND role IN('user','assistant')"
        });
    }
    (!parts.is_empty()).then(|| format!("{} ORDER BY 4,1", parts.join(" UNION ALL ")))
}

pub(super) fn threads(db: &Connection) -> Result<Vec<Thread>> {
    let tables = tables(db)?;
    let v2 = tables.contains("orchestration_v2_projection_threads");
    let mut parts = vec![];
    if v2 {
        parts.push(
            "SELECT thread_id,project_id,title,created_at,updated_at,
            json_extract(payload_json,'$.worktreePath') AS worktree,
            json_extract(payload_json,'$.modelSelection.model') AS model,
            CASE WHEN json_extract(payload_json,'$.lineage.relationshipToParent')='subagent'
              THEN json_extract(payload_json,'$.lineage.parentThreadId') END AS parent,
            active_provider_thread_id AS active
            FROM orchestration_v2_projection_threads WHERE deleted_at IS NULL"
                .to_owned(),
        );
    }
    if tables.contains("projection_threads") {
        let columns: HashSet<String> = rows(
            db,
            "SELECT name FROM pragma_table_info('projection_threads')",
            |r| r.get(0),
        )?
        .into_iter()
        .collect();
        let model = if columns.contains("model_selection_json") {
            "CASE WHEN json_valid(model_selection_json) THEN json_extract(model_selection_json,'$.model') END"
        } else if columns.contains("model") {
            "model"
        } else {
            "NULL"
        };
        let mut v1 = format!(
            "SELECT thread_id,project_id,title,created_at,updated_at,worktree_path AS worktree,{model} AS model,
            NULL AS parent,NULL AS active FROM projection_threads v1 WHERE deleted_at IS NULL"
        );
        if v2 {
            v1.push_str(" AND NOT EXISTS(SELECT 1 FROM orchestration_v2_projection_threads v2 WHERE v2.thread_id=v1.thread_id)");
        }
        parts.push(v1);
    }
    if parts.is_empty() {
        return Err("Unrecognized T3 Code database".into());
    }
    let mut messages = vec![];
    if tables.contains("orchestration_v2_projection_messages") {
        messages.push("EXISTS(SELECT 1 FROM orchestration_v2_projection_messages m WHERE m.thread_id=t.thread_id AND m.role IN('user','assistant'))");
    }
    if tables.contains("projection_thread_messages") {
        messages.push("EXISTS(SELECT 1 FROM projection_thread_messages m WHERE m.thread_id=t.thread_id AND m.role IN('user','assistant'))");
    }
    messages.push("0");
    let mut providers: HashMap<String, Link> = HashMap::new();
    let mut direct: HashMap<String, HashSet<Link>> = HashMap::new();
    if tables.contains("orchestration_v2_projection_provider_threads") {
        let found = rows(
            db,
            "SELECT provider_thread_id,thread_id,json_extract(payload_json,'$.nativeThreadRef.driver'),
            json_extract(payload_json,'$.nativeThreadRef.nativeId'),
            coalesce(json_extract(payload_json,'$.nativeThreadRef.strength')='strong',0)
            FROM orchestration_v2_projection_provider_threads WHERE thread_id IS NOT NULL AND owner_node_id IS NULL",
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, link(r.get(2)?, r.get(3)?, r.get(4)?))),
        )?;
        for (provider, thread, link) in found {
            direct.entry(thread).or_default().insert(link.clone());
            providers.insert(provider, link);
        }
    }
    let mut legacy: HashMap<String, Link> = HashMap::new();
    if tables.contains("provider_session_runtime") {
        legacy.extend(rows(
            db,
            "SELECT thread_id,provider_name,CASE WHEN json_valid(resume_cursor_json) THEN
            json_extract(resume_cursor_json,CASE provider_name WHEN 'claudeAgent' THEN '$.resume' ELSE '$.threadId' END) END
            FROM provider_session_runtime",
            |r| Ok((r.get(0)?, link(r.get(1)?, r.get(2)?, true))),
        )?);
    }
    let sql = format!(
        "SELECT t.thread_id,coalesce(nullif(nullif(trim(t.title),'New thread'),'Untitled thread'),''),
            coalesce(nullif(t.worktree,''),p.workspace_root,''),coalesce(t.model,''),t.created_at,t.updated_at,
            coalesce(t.parent,''),t.active,{}
         FROM ({}) AS t LEFT JOIN projection_projects p ON p.project_id=t.project_id",
        messages.join(" OR "),
        parts.join(" UNION ALL "),
    );
    let mut threads = rows(db, &sql, |r| {
        let id: String = r.get(0)?;
        let active: Option<String> = r.get(7)?;
        let native = match (active.and_then(|a| providers.get(&a)), direct.get(&id)) {
            (Some(link), _) => link.clone(),
            (None, Some(links)) => {
                let mut strong = links.iter().flatten();
                strong.next().filter(|_| strong.next().is_none()).cloned()
            }
            (None, None) => legacy.get(&id).cloned().flatten(),
        };
        Ok(Thread {
            id,
            title: r.get(1)?,
            cwd: r.get(2)?,
            model: r.get(3)?,
            created: r.get(4)?,
            updated: r.get(5)?,
            parent: r.get(6)?,
            native,
            messages: r.get(8)?,
        })
    })?;
    if tables.contains("orchestration_v2_projection_subagents") {
        let tasks: HashMap<String, (String, String)> = rows(
            db,
            "SELECT child_thread_id,thread_id,json_extract(payload_json,'$.nativeTaskRef.nativeId')
            FROM orchestration_v2_projection_subagents WHERE origin='provider_native' AND child_thread_id IS NOT NULL
            AND json_extract(payload_json,'$.nativeTaskRef.driver')='claudeAgent'
            AND json_extract(payload_json,'$.nativeTaskRef.strength')='strong'
            AND json_extract(payload_json,'$.nativeTaskRef.nativeId')<>''",
            |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))),
        )?
        .into_iter()
        .collect();
        let sessions: HashMap<String, String> = threads
            .iter()
            .filter_map(|t| match &t.native {
                Some(("claude", id)) => Some((t.id.clone(), id.clone())),
                _ => None,
            })
            .collect();
        for thread in threads.iter_mut().filter(|t| t.native.is_none()) {
            if let Some((parent, task)) = tasks.get(&thread.id)
                && let Some(session) = sessions.get(parent)
            {
                thread.native = Some(("claude", format!("{session}:agent-{task}")));
            }
        }
    }
    let mut owners: HashMap<Link, usize> = HashMap::new();
    for thread in &threads {
        *owners.entry(thread.native.clone()).or_default() += 1;
    }
    for thread in &mut threads {
        if owners[&thread.native] > 1 {
            thread.native = None;
        }
    }
    threads.retain(|t| t.messages || t.native.is_some());
    Ok(threads)
}

fn agent(db: &Connection, source: &str, external: &str) -> Result<Option<String>> {
    Ok(db
        .prepare_cached("SELECT id FROM agents WHERE source=? AND external_id=?")?
        .query_row([source, external], |r| r.get(0))
        .optional()?)
}

pub(super) fn run(
    store: &mut Store,
    home: &Path,
    path: Option<&Path>,
    explicit: bool,
    selected: &[&str],
) -> Result<()> {
    let Some(Database {
        file,
        journals: root,
        db: t3,
    }) = open(home, path, explicit)?
    else {
        if explicit {
            store.report.error("t3", "No T3 Code database found");
        }
        return Ok(());
    };
    let threads = threads(&t3)?;
    let mut linked: HashMap<&'static str, HashSet<&str>> = HashMap::new();
    for thread in &threads {
        let Some((source, id)) = &thread.native else {
            continue;
        };
        if selected.contains(source) || agent(&store.db, "t3", &thread.id)?.is_some() {
            continue;
        }
        linked.entry(source).or_default().insert(id);
    }
    for (source, ids) in linked {
        let mut files = native::journals(store, source, home, root.as_deref(), false);
        files
            .retain(|p| native::identity(source, p).is_ok_and(|(id, _)| ids.contains(id.as_str())));
        native::import(store, source, files, false)?;
    }
    let sql = messages_sql(&tables(&t3)?);
    let total = threads.len();
    for (n, thread) in threads.iter().enumerate() {
        store.progress("t3", n + 1, total)?;
        if let Err(e) = import(store, &t3, sql.as_deref(), &file, thread) {
            if e.is::<rusqlite::Error>() {
                return Err(e);
            }
            store
                .report
                .error(format!("T3 Code thread {}", thread.id), e);
        }
    }
    Ok(())
}

fn import(
    store: &mut Store,
    t3: &Connection,
    sql: Option<&str>,
    file: &Path,
    thread: &Thread,
) -> Result<()> {
    if agent(&store.db, "t3", &thread.id)?.is_none()
        && let Some((source, id)) = &thread.native
        && let Some(agent) = agent(&store.db, source, id)?
    {
        return overlay(&store.db, thread, &agent);
    }
    let Some(sql) = sql else { return Ok(()) };
    let mut stmt = t3.prepare_cached(sql)?;
    let messages = stmt
        .query_map([&thread.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let latest = messages
        .iter()
        .map(|m| m.4.as_str())
        .max()
        .unwrap_or_default();
    let version = format!(
        "{}:{}:{}:{latest}",
        thread.updated,
        thread.title,
        messages.len()
    );
    let key = format!("t3:{}#{}", file.display(), thread.id);
    if messages.is_empty() || store.unchanged(&key, &version)? {
        return Ok(());
    }
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let created = timestamp(&tx, &json!(thread.created))?.unwrap_or_default();
    let mut session = Session::start(&tx, "t3", &thread.id, &thread.cwd, created)?;
    session.model.clone_from(&thread.model);
    if !thread.parent.is_empty() {
        session.parent = format!("t3:{}", thread.parent);
    }
    for (id, role, body, time, _) in &messages {
        if body.trim().is_empty() {
            continue;
        }
        let time = timestamp(&tx, &json!(time))?.unwrap_or(session.updated);
        let key = format!("i:{}:t3:{id}", session.id);
        session.event(&tx, &key, role, body, &json!({"source":"t3"}), time)?;
    }
    if !thread.title.is_empty() {
        session.title.clone_from(&thread.title);
    }
    let count = session.finish(&tx, "")?;
    remember(&tx, &key, &version)?;
    tx.commit()?;
    store.report.events += count;
    store.report.sessions += 1;
    Ok(())
}

fn overlay(db: &Connection, thread: &Thread, agent: &str) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO import_refs VALUES(?,?)")?
        .execute([format!("t3:{}", thread.id).as_str(), agent])?;
    if !thread.parent.is_empty() {
        db.prepare_cached("INSERT OR IGNORE INTO import_parents VALUES(?,?)")?
            .execute([agent, format!("t3:{}", thread.parent).as_str()])?;
    }
    db.prepare_cached(
        "UPDATE agents SET title=?2 WHERE id=?1 AND title_source='import' AND ?2<>'' AND state='idle'
         AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=?1) AND NOT EXISTS(SELECT 1 FROM import_moves WHERE agent=?1)",
    )?
    .execute([agent, thread.title.as_str()])?;
    Ok(())
}
