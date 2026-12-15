use super::*;
use std::process::Command;

pub(super) fn parent(v: &Value) -> &str {
    [
        text(&v["labels"], "paseo.parent-agent-id"),
        text(v, "parentAgentId"),
        text(v, "creatorAgentId"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default()
}

fn read(db: &Connection, path: &Path) -> Result<Meta> {
    let v: Value = serde_json::from_slice(&fs::read(path)?)?;
    let persistence = &v["persistence"];
    let plugin = &persistence["metadata"]["pluginProviderPersistence"]["data"];
    let provider = text(&v, "provider");
    let source = match provider {
        "omp" | "claude" | "codex" => provider,
        "claude-code" => "claude",
        "agy" | "agy2" | "antigravity" => "agy",
        _ => return Err(format!("Unsupported Paseo provider: {provider}").into()),
    };
    let handle = text(persistence, "nativeHandle");
    let external = [
        text(plugin, "conversationId"),
        text(plugin, "sessionId"),
        text(persistence, "sessionId"),
        handle,
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .ok_or("Missing provider handle")?;
    let parent = parent(&v);
    let id = text(&v, "id");
    if id.is_empty() || id.starts_with('-') || id.contains(char::is_whitespace) {
        return Err("Invalid Paseo agent ID".into());
    }
    Ok(Meta {
        id: id.into(),
        parent: parent.into(),
        title: text(&v, "title").trim().into(),
        model: text(&v["config"], "model").into(),
        effort: text(&v["config"], "thinkingOptionId").into(),
        cwd: text(&v, "cwd").into(),
        created: v["createdAt"].clone(),
        provider: provider.into(),
        cost_usd: v["totalCostUsd"].as_f64().filter(|n| *n > 0.),
        key: format!("{source}:{external}"),
        handle: handle.into(),
        path: path.into(),
        status: text(&v, "lastStatus").into(),
        archived: !v["archivedAt"].is_null(),
        updated: timestamp(db, &v["updatedAt"])?.unwrap_or_default(),
    })
}

impl Store {
    pub(super) fn paseo(&mut self, root: &Path) {
        if !root.exists() {
            return;
        }
        let mut owners = HashSet::new();
        walk(root, &mut self.report, &mut |p, report| {
            if p.extension().is_none_or(|x| x != "json") {
                return;
            }
            let m = match read(&self.db, p) {
                Ok(m) => Arc::new(m),
                Err(e) => {
                    report.error(p.display(), e);
                    return;
                }
            };
            if !m.archived && !owners.insert(m.id.clone()) {
                self.duplicates.insert(format!("paseo:{}", m.id));
            }
            let mut keys = vec![m.key.clone()];
            if m.handle.starts_with('/') {
                keys.push(format!("{}:{}", m.key.split_once(':').unwrap().0, m.handle));
            }
            for key in keys {
                if let Some(other) = self.meta.get(&key) {
                    if !other.archived && !m.archived && other.id != m.id {
                        self.duplicates.insert(key.clone());
                    }
                    if (!other.archived, other.updated) >= (!m.archived, m.updated) {
                        continue;
                    }
                }
                Arc::make_mut(&mut self.meta).insert(key, m.clone());
            }
        });
    }

    pub(super) fn apply_meta(&mut self) -> Result<()> {
        let db = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (key, m) in self.meta.iter() {
            if *key != m.key {
                continue;
            }
            let agent: Option<String> = db.prepare_cached("SELECT agent FROM import_refs WHERE ref=?1 OR ref=?2 ORDER BY ref=?1 DESC LIMIT 1")?
                .query_row(params![key, format!("{}:{}", key.split_once(':').unwrap().0, m.handle)], |r| r.get(0)).optional()?;
            let Some(agent) = agent else { continue };
            db.prepare_cached("INSERT OR REPLACE INTO import_refs VALUES(?,?)")?
                .execute(params![format!("paseo:{}", m.id), agent])?;
            if !m.parent.is_empty() {
                db.prepare_cached("INSERT OR REPLACE INTO import_parents VALUES(?,?)")?
                    .execute(params![agent, format!("paseo:{}", m.parent)])?;
            }
            let updated = db.prepare_cached("UPDATE agents SET title=CASE WHEN title_source='import' AND ?2<>'' THEN ?2 ELSE title END,
                cwd=coalesce(nullif(?3,''),cwd),model=coalesce(?4,model),effort=coalesce(?5,effort),created=min(created,coalesce(?6,created))
                WHERE id=?1 AND state='idle' AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=?1)
                AND NOT EXISTS(SELECT 1 FROM import_moves WHERE agent=?1)")?
                .execute(params![agent,m.title,m.cwd,(!m.model.is_empty()).then(|| model(&m.model)),
                    (!m.effort.is_empty()).then(|| effort(&m.effort)),timestamp(&db,&m.created)?])?;
            if updated > 0
                && let Some(usd) = m.cost_usd
            {
                db.prepare_cached("INSERT INTO events(agent,kind,body,time,data,key)
                    VALUES(?1,'import_cost','',?2,json_object('usd',?3),'i:'||?1||':paseo:cost')
                    ON CONFLICT(key) DO UPDATE SET time=excluded.time,data=excluded.data WHERE data IS NOT excluded.data")?
                    .execute(params![agent,m.updated,usd])?;
            }
        }
        db.commit()?;
        Ok(())
    }
}

fn destination(db: &Connection, id: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT agent FROM import_refs WHERE ref=?",
            [format!("paseo:{id}")],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn import_agent(id: &str) -> Result<Value> {
    if id.is_empty() || id.starts_with('-') || id.contains(char::is_whitespace) {
        return Err("Specify a full Paseo agent ID".into());
    }
    let lock = lock_file()?;
    if let Err(e) = lock.try_lock() {
        match e {
            fs::TryLockError::WouldBlock => {
                eprintln!("Waiting for the current import to finish…");
                lock.lock()?;
            }
            fs::TryLockError::Error(e) => return Err(e.into()),
        }
    }
    let mut store = Store::open()?;
    if let Some(agent) = destination(&store.db, id)? {
        return Ok(json!({"id":agent,"imported":false}));
    }
    let (home, paseo) = roots(None)?;
    store.paseo(&paseo.join("agents"));
    Arc::make_mut(&mut store.meta).retain(|_, m| m.id == id && !m.archived);
    let mut owners = store.meta.iter().filter(|(k, m)| **k == m.key);
    let (_, owner) = owners
        .next()
        .ok_or("No unarchived Paseo agent with that exact ID")?;
    if owners.next().is_some() || store.meta.keys().any(|k| store.duplicates.contains(k)) {
        return Err("Ambiguous Paseo session ownership".into());
    }
    let owner = owner.clone();
    // A previous provider-only import may have committed before Paseo metadata was linked.
    store.apply_meta()?;
    if let Some(agent) = destination(&store.db, id)? {
        store.link()?;
        return Ok(json!({"id":agent,"imported":false}));
    }
    space()?;
    let item = journal(&home, &paseo, &mut store, &owner)?;
    let version = control::signature(&item)?;
    let (mut stage, agent) = control::stage(&item)?;
    check_owner(&store.db, &owner)?;
    if destination(&stage, id)?.as_deref() != Some(&agent) || control::signature(&item)? != version
    {
        return Err("Paseo journal changed or does not match the requested agent".into());
    }
    control::publish(&mut stage, &agent, None)?;
    store.link()?;
    Ok(json!({"id":agent,"imported":true}))
}

fn journal(
    home: &Path,
    paseo: &Path,
    store: &mut Store,
    owner: &Arc<Meta>,
) -> Result<catalog::Item> {
    let (provider, id) = owner.key.split_once(':').unwrap();
    let source = if owner.provider == "agy2" {
        "agy2"
    } else {
        SOURCES
            .iter()
            .copied()
            .find(|s| *s == provider)
            .ok_or("Unsupported provider")?
    };
    let mut item = catalog::Item {
        source,
        external: id.into(),
        owner: Some(owner.clone()),
        ..Default::default()
    };
    if provider == "agy" {
        let accounts = agy::accounts(store, home, None, &[source])?;
        let account = accounts
            .get(source)
            .filter(|a| a.items.contains_key(id))
            .ok_or("Antigravity conversation not found")?;
        item.path.clone_from(&account.root);
        return Ok(item);
    }
    let identity = |path: &Path| -> Result<String> {
        if source == "omp" {
            let mut reader = std::io::BufReader::new(fs::File::open(path)?);
            let (header, _) = omp::header(&mut reader, &mut Vec::new(), &mut 0)?;
            Ok(text(&header, "id").into())
        } else {
            Ok(native::identity(source, path)?.0)
        }
    };
    let handle = Path::new(&owner.handle);
    if handle.is_absolute() {
        item.path = handle.into();
        if id == owner.handle {
            item.external = identity(handle)?;
        }
    } else {
        let files = if source == "omp" {
            omp::files(store, home, paseo, None)?
        } else {
            native::files(source, home, None, false, &mut store.report)
        };
        let mut matches = files.into_iter().filter(|p| {
            p.extension().is_some_and(|x| x == "jsonl") && identity(p).is_ok_and(|v| v == id)
        });
        item.path = matches.next().ok_or("Provider journal not found")?;
        if matches.next().is_some() {
            return Err("Multiple journals claim this session".into());
        }
    }
    Ok(item)
}

fn cli(args: &[&str]) -> Result<Value> {
    let (_, home) = roots(None)?;
    let out = Command::new("timeout")
        .args(["-k", "2", "25", "paseo", "agent"])
        .args(args)
        .arg("--json")
        .arg("--home")
        .arg(home)
        .env_remove("PASEO_HOST")
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "Paseo agent {} failed: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        )
        .into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

pub(super) fn notify(id: &str, notice: &str) -> Result<()> {
    if id.is_empty() {
        return Err("Missing Paseo agent ID".into());
    }
    let receipt = cli(&["send", "--behavior", "queue", "--no-wait", id, notice])?;
    if receipt["agentId"] != id || !matches!(text(&receipt, "status"), "sent" | "queued") {
        return Err("Paseo did not confirm the handoff".into());
    }
    Ok(())
}

pub(super) fn list() -> Result<HashMap<String, Value>> {
    let Value::Array(rows) = cli(&["ls", "--global", "--background"])? else {
        return Err("Expected a list of Paseo agents".into());
    };
    Ok(rows
        .into_iter()
        .map(|row| (text(&row, "id").into(), row))
        .collect())
}

fn field<'a>(v: &'a Value, upper: &str, lower: &str) -> &'a str {
    v[upper].as_str().unwrap_or_else(|| text(v, lower))
}

fn check_owner(db: &Connection, m: &Meta) -> Result<Meta> {
    let current = read(db, &m.path)?;
    if current.id != m.id
        || current.key != m.key
        || current.handle != m.handle
        || current.provider != m.provider
        || current.archived
    {
        return Err("Paseo ownership changed. Check the source before retrying.".into());
    }
    Ok(current)
}

pub(super) fn inspect(db: &Connection, m: &Meta) -> Result<Option<String>> {
    if check_owner(db, m)?.parent != m.parent {
        return Err("Paseo parent changed. Rescan before moving.".into());
    }
    let v = cli(&["inspect", &m.id])?;
    let reported_parent = parent(&v);
    if !reported_parent.is_empty() && reported_parent != m.parent {
        return Err("Paseo reported a different parent. Rescan before moving.".into());
    }
    if field(&v, "Id", "id") != m.id
        || field(&v, "Provider", "provider").split('/').next() != Some(m.provider.as_str())
        || v["Archived"] == true
        || v["archived"] == true
    {
        return Err("Paseo returned a different or archived agent".into());
    }
    if v["PendingPermissions"]
        .as_array()
        .or_else(|| v["pendingPermissions"].as_array())
        .is_some_and(|p| !p.is_empty())
    {
        return Err("Resolve pending permissions in Paseo before moving".into());
    }
    match field(&v, "Status", "status") {
        "idle" | "closed" => Ok(Some(field(&v, "UpdatedAt", "updatedAt").to_owned())),
        "running" => Ok(None),
        state => Err(format!("Paseo did not confirm an idle session (state: {state})").into()),
    }
}

pub(super) fn stop(db: &Connection, m: &Meta) -> Result<String> {
    let stopped = cli(&["stop", &m.id])?;
    if stopped["agentIds"]
        .as_array()
        .is_some_and(|ids| ids.iter().any(|id| id.as_str() != Some(m.id.as_str())))
    {
        return Err("Paseo returned an unexpected agent while pausing".into());
    }
    let wait = cli(&["wait", &m.id, "--timeout", "15"])?;
    if wait["status"].as_str().is_some_and(|state| state != "idle") {
        return Err(format!("Paseo did not become idle ({})", text(&wait, "status")).into());
    }
    inspect(db, m)?.ok_or_else(|| "Paseo is still running after stop".into())
}
