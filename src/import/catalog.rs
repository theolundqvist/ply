use super::*;
use std::io::{BufReader, Seek, SeekFrom};

pub(super) fn name(source: &str) -> &'static str {
    match source {
        "omp" => "OMP",
        "claude" => "Claude Code",
        "codex" => "Codex",
        "agy" | "agy2" => "Antigravity",
        "t3" => "T3 Code",
        "paseo" => "Paseo",
        _ => unreachable!(),
    }
}

pub(super) fn provider(source: &'static str) -> &'static str {
    if source == "agy2" { "agy" } else { source }
}

#[derive(Clone, Default)]
pub(super) struct Item {
    pub source: &'static str,
    pub external: String,
    pub parent: String,
    pub path: PathBuf,
    pub owner: Option<Arc<Meta>>,
    pub running: bool,
    pub blocked: Option<String>,
    pub title: String,
    pub updated: i64,
    pub cwd: String,
    pub model: String,
    pub steps: i64,
    pub version: String,
    pub imported: bool,
    pub check_writer: bool,
}

impl Item {
    pub fn key(&self) -> String {
        format!("{}:{}", provider(self.source), self.external)
    }

    fn row(&self, subagents: usize, running_agents: usize) -> Value {
        let source = name(self.source);
        let source = if self.owner.is_some() {
            format!("Paseo · {source}")
        } else {
            source.into()
        };
        json!({"id":self.key(),"title":self.title,"cwd":self.cwd,"source":source,"model":crate::registry::model_id(&self.model),
            "paseoHandoff":self.owner.is_some(),
            "subagents":subagents,"runningAgents":running_agents,
            "steps":self.steps,"updated":self.updated,
            "running":running_agents > 0,"blocked":self.blocked})
    }
}

#[derive(Clone, Default)]
pub(super) struct Index {
    pub sources: Vec<Value>,
    pub sessions: Vec<Value>,
    pub shared: Vec<Value>,
    pub items: HashMap<String, Item>,
    pub children: HashMap<String, Vec<Item>>,
}

struct Scan {
    index: Index,
    aliases: HashMap<String, String>,
    existing: HashSet<String>,
    taken: HashSet<String>,
    known: HashMap<&'static str, HashSet<String>>,
    statuses: HashMap<String, Value>,
    matched: HashSet<String>,
    since: i64,
    omp_index: Option<Connection>,
}

pub(super) fn scan() -> Result<Index> {
    let (home, paseo) = roots(None)?;
    let mut store = Store::new(crate::db()?)?;
    control::progress("Reading Paseo agents…".into());
    store.paseo(&paseo.join("agents"));
    let statuses = if store.meta.is_empty() || !paseo.join("paseo.pid").try_exists()? {
        HashMap::new()
    } else {
        paseo::list().unwrap_or_else(|e| {
            store.report.error("Paseo", e);
            HashMap::new()
        })
    };
    let omp_dir = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("omp");
    let mut scan = Scan {
        index: Index::default(),
        aliases: HashMap::new(),
        existing: HashSet::new(),
        taken: HashSet::new(),
        known: HashMap::new(),
        statuses,
        matched: HashSet::new(),
        since: crate::now() - 24 * 60 * 60 * 1000,
        omp_index: Connection::open_with_flags(
            omp_dir.join("transcripts.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok(),
    };
    {
        let mut stmt = store.db.prepare("SELECT source||':'||external_id,state!='idle' OR EXISTS(SELECT 1 FROM inbox WHERE agent=a.id) OR EXISTS(SELECT 1 FROM import_moves WHERE agent=a.id) FROM agents a WHERE source IS NOT NULL AND external_id IS NOT NULL")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if row.get::<_, bool>(1)? {
                scan.taken.insert(key.clone());
            }
            scan.existing.insert(key);
        }
    }
    for source in ["omp", "claude", "codex"] {
        control::progress(format!("Reading {}…", name(source)));
        let files = if source == "omp" {
            omp::files(&mut store, &home, &paseo, None)?
        } else {
            native::journals(&mut store, source, &home, None, false)
        };
        for (n, file) in files.into_iter().enumerate() {
            if n % 1000 == 999 {
                control::progress(format!("Reading {} · {} files", name(source), n + 1));
            }
            if let Err(e) = scan.file(&store, source, &file) {
                store.report.error(file.display(), e);
            }
        }
    }
    control::progress("Reading Antigravity conversations…".into());
    for account in agy::accounts(&mut store, &home, None, false)? {
        for (id, mut c) in account.items {
            let mut item = Item {
                source: "agy",
                external: id,
                path: account.root.clone(),
                updated: c.updated,
                steps: c.steps.unwrap_or_default(),
                running: c.running,
                title: std::mem::take(&mut c.title),
                cwd: std::mem::take(&mut c.cwd),
                model: std::mem::take(&mut c.agent),
                ..Item::default()
            };
            if item.updated == 0 {
                item.updated = c.file.as_deref().map_or(0, modified);
            }
            if c.file.is_none() {
                item.blocked = Some("Conversation database unavailable".into());
            }
            if !c.parent.is_empty() {
                item.parent = format!("agy:{}", c.parent);
            }
            if scan.register(&store, &mut item) && (item.steps > 0 || item.running || c.running) {
                if c.running && !item.running {
                    item.running = true;
                    item.blocked = Some("Antigravity still reports activity".into());
                }
                scan.add(item, &[]);
            }
        }
    }
    control::progress("Reading T3 Code…".into());
    match t3::open(&home, None, false).and_then(|db| db.map(|t3| t3::threads(&t3.db)).transpose()) {
        Ok(threads) => {
            for thread in threads.into_iter().flatten() {
                let own = format!("t3:{}", thread.id);
                let key = match &thread.native {
                    Some((source, id)) if !scan.existing.contains(&own) => {
                        let key = format!("{source}:{id}");
                        let found = scan.known.get(source).is_some_and(|ids| ids.contains(&key));
                        (found || scan.existing.contains(&key)).then_some(key)
                    }
                    _ => None,
                };
                if let Some(key) = key.or_else(|| thread.messages.then_some(own)) {
                    scan.known.entry("t3").or_default().insert(key);
                }
            }
        }
        Err(e) => store.report.error("T3 Code", e),
    }
    let parents: HashMap<_, _> = store
        .meta
        .values()
        .filter(|m| !m.parent.is_empty() && !scan.matched.contains(&m.id))
        .map(|m| (m.id.as_str(), m.parent.as_str()))
        .collect();
    for (id, row) in std::mem::take(&mut scan.statuses) {
        let running = row["status"] == "running";
        let parent = parents
            .get(id.as_str())
            .copied()
            .unwrap_or_else(|| paseo::parent(&row));
        if !scan.matched.contains(&id) && (running || !parent.is_empty()) {
            let reason = format!("No matching journal for {} session", text(&row, "provider"));
            if running {
                store.report.error(format!("Paseo {id}"), &reason);
            }
            let mut item = Item {
                source: "paseo",
                external: id.clone(),
                running,
                blocked: Some(reason),
                title: text(&row, "name").into(),
                cwd: text(&row, "cwd").into(),
                model: text(&row, "provider").into(),
                updated: timestamp(&store.db, &row["updatedAt"])?.unwrap_or_default(),
                ..Item::default()
            };
            if item.title.is_empty() {
                item.title = format!("Paseo · {id}");
            }
            if !parent.is_empty() {
                item.parent = format!("paseo:{parent}");
            }
            scan.add(item, &[]);
        }
    }
    scan.group(&mut store.report);
    for &source in PROVIDERS {
        let owned = scan.known.get("paseo");
        let ids = scan.known.get(source);
        let missing = if source == "paseo" {
            store
                .meta
                .iter()
                .filter(|(k, m)| **k == m.key && !scan.matched.contains(&m.id))
                .count()
        } else {
            0
        };
        if ids.is_none() && missing == 0 {
            continue;
        }
        let detail = match source {
            "omp" => "Claude, Codex and Gemini",
            "claude" => "Local projects and subagents",
            "codex" => "Sessions and archives",
            "agy" => "Conversations across all accounts",
            "t3" => "Threads and workspaces",
            _ => "Chats and workspaces",
        };
        let found = ids.map_or(0, HashSet::len);
        let matched = ids.map_or(0, |s| s.intersection(&scan.existing).count());
        let mut row = json!({"id":source,"name":name(source),"detail":detail,"found":found,"matched":matched});
        if source == "paseo" {
            row["missing"] = missing.into();
        } else if let (Some(ids), Some(owned)) = (ids, owned) {
            let mut overlap = 0;
            let mut imported = 0;
            for key in ids.intersection(owned) {
                overlap += 1;
                imported += usize::from(scan.existing.contains(key));
            }
            row["overlap"] = overlap.into();
            row["overlap_imported"] = imported.into();
        }
        scan.index.sources.push(row);
    }
    let mut groups: HashMap<Vec<&str>, [usize; 2]> = HashMap::new();
    let wrapped: HashSet<_> = ["t3", "paseo"]
        .iter()
        .filter_map(|s| scan.known.get(s))
        .flatten()
        .collect();
    for key in wrapped {
        let sources: Vec<_> = PROVIDERS
            .iter()
            .copied()
            .filter(|s| scan.known.get(s).is_some_and(|ids| ids.contains(key)))
            .collect();
        if sources.len() < 2 {
            continue;
        }
        let group = groups.entry(sources).or_default();
        group[0] += 1;
        group[1] += usize::from(scan.existing.contains(key));
    }
    scan.index.shared = groups
        .into_iter()
        .map(|(sources, [found, matched])| json!({"sources":sources,"found":found,"matched":matched}))
        .collect();
    let mut sessions: Vec<_> = scan
        .index
        .items
        .iter()
        .map(|(key, item)| {
            let children = scan.index.children.get(key).map_or(&[][..], Vec::as_slice);
            let running = usize::from(item.running) + children.iter().filter(|c| c.running).count();
            (item, children.len(), running)
        })
        .collect();
    sessions.sort_by(|(a, _, live_a), (b, _, live_b)| {
        (*live_b > 0)
            .cmp(&(*live_a > 0))
            .then(b.updated.cmp(&a.updated))
            .then(a.external.cmp(&b.external))
    });
    scan.index.sessions = sessions
        .into_iter()
        .map(|(item, total, running)| item.row(total, running))
        .collect();
    control::errors(&Value::Array(store.report.errors));
    Ok(scan.index)
}

impl Scan {
    fn register(&mut self, store: &Store, item: &mut Item) -> bool {
        let key = item.key();
        self.known
            .entry(provider(item.source))
            .or_default()
            .insert(key.clone());
        item.imported = self.existing.contains(&key);
        if let Some(m) = store.owner(provider(item.source), &item.external, &item.path) {
            self.known.entry("paseo").or_default().insert(key.clone());
            self.matched.insert(m.id.clone());
            if m.archived {
                return false;
            }
            item.owner = Some(m.clone());
            if !m.parent.is_empty() {
                item.parent = format!("paseo:{}", m.parent);
            }
            if !m.title.is_empty() {
                item.title.clone_from(&m.title);
            }
            if !m.model.is_empty() {
                item.model.clone_from(&m.model);
            }
            if !m.cwd.is_empty() {
                item.cwd.clone_from(&m.cwd);
            }
            item.updated = item.updated.max(m.updated);
            let row = self.statuses.get(&m.id);
            let state = row.map(|row| text(row, "status"));
            item.running = state.unwrap_or(&m.status) == "running";
            if !matches!(state, Some("running" | "idle" | "closed")) {
                item.blocked = Some("Paseo could not confirm the agent state".into());
            }
            let parent = row.map(paseo::parent).unwrap_or_default();
            if !parent.is_empty() && parent != m.parent {
                if m.parent.is_empty() {
                    item.parent = format!("paseo:{parent}");
                }
                item.blocked =
                    Some("Paseo reports a different parent. Rescan before moving.".into());
            }
            if item.source == "omp"
                && m.handle.starts_with('/')
                && item.path != Path::new(&m.handle)
            {
                item.blocked = Some("Paseo is using a different journal".into());
            }
            let path_key = format!("{}:{}", provider(item.source), item.path.display());
            if store.duplicates.contains(&key)
                || store.duplicates.contains(&path_key)
                || store.duplicates.contains(&format!("paseo:{}", m.id))
                || store
                    .meta
                    .get(&path_key)
                    .is_some_and(|p| !p.archived && p.id != m.id)
            {
                item.blocked = Some("More than one Paseo agent owns this session".into());
            }
        }
        !self.taken.contains(&key)
    }

    fn add(&mut self, mut item: Item, previous: &[Value]) {
        let key = item.key();
        if let Some(other) = self.index.items.get_mut(&key) {
            if other.path != item.path {
                other.blocked = Some("Multiple journals claim this session".into());
                if other.parent.is_empty() {
                    other.parent = item.parent;
                }
            }
            return;
        }
        let mut alias = |reference: String| {
            if let Some(other) = self.aliases.get(&reference) {
                if other != &key {
                    item.blocked = Some("Multiple journals claim this session".into());
                    self.index.items.get_mut(other).unwrap().blocked = item.blocked.clone();
                }
            } else {
                self.aliases.insert(reference, key.clone());
            }
        };
        if item.source == "omp" {
            alias(format!("omp:{}", item.path.display()));
            for file in previous.iter().filter_map(Value::as_str) {
                alias(format!("omp:{file}"));
            }
        }
        if let Some(owner) = &item.owner {
            alias(format!("paseo:{}", owner.id));
        }
        self.index.items.insert(key, item);
    }

    fn group(&mut self, report: &mut Report) {
        let mut roots = std::mem::take(&mut self.index.items);
        let mut pending = HashMap::<String, Vec<Item>>::new();
        for (_, item) in roots.extract_if(|_, item| !item.parent.is_empty()) {
            let parent = self.aliases.get(&item.parent).unwrap_or(&item.parent);
            if let Some(children) = pending.get_mut(parent) {
                children.push(item);
            } else {
                pending.insert(parent.clone(), vec![item]);
            }
        }
        for (key, mut root) in roots {
            let recent = root.running || root.updated >= self.since;
            let mut children = pending.remove(&key).unwrap_or_default();
            let mut i = 0;
            while i < children.len() {
                let child = &mut children[i];
                if !recent && child.updated >= self.since {
                    self.prepare(child, report);
                }
                if let Some(descendants) = pending.remove(&child.key()) {
                    children.extend(descendants);
                }
                i += 1;
            }
            if !recent && !children.iter().any(|c| c.running) {
                continue;
            }
            if !self.prepare(&mut root, report) || (root.steps == 0 && !root.running) {
                continue;
            }
            for child in &mut children {
                if recent || child.updated < self.since {
                    self.prepare(child, report);
                }
            }
            if !children.is_empty() {
                self.index.children.insert(key.clone(), children);
            }
            self.index.items.insert(key, root);
        }
        let leases = task_leases(self.index.children.values().flatten());
        for (key, children) in &mut self.index.children {
            let root = self.index.items.get_mut(key).unwrap();
            for child in children {
                if child.check_writer
                    && leases
                        .as_ref()
                        .is_ok_and(|busy| !busy.contains(&child.external))
                {
                    child.running = false;
                }
                if child.running
                    && child.owner.is_none()
                    && child.source == "omp"
                    && child.blocked.is_none()
                {
                    child.blocked = Some(
                        if leases.is_err() {
                            "OMP could not confirm task ownership"
                        } else {
                            "Pause this session in OMP first, then rescan"
                        }
                        .into(),
                    );
                }
                if root.blocked.is_none()
                    && let Some(reason) = &child.blocked
                {
                    let name = if child.title.is_empty() {
                        &child.external
                    } else {
                        &child.title
                    };
                    root.blocked = Some(format!("Subagent {name}: {reason}"));
                }
            }
        }
        self.index.items.retain(|key, root| {
            root.running
                || root.updated >= self.since
                || self
                    .index
                    .children
                    .get(key)
                    .is_some_and(|children| children.iter().any(|c| c.running))
        });
        self.index
            .children
            .retain(|key, _| self.index.items.contains_key(key));
    }

    fn prepare(&self, item: &mut Item, report: &mut Report) -> bool {
        if let Err(e) = describe(item, self.omp_index.as_ref()) {
            report.error(item.path.display(), &e);
            item.blocked = Some(e.to_string());
            return false;
        }
        true
    }

    fn file(&mut self, store: &Store, source: &'static str, file: &Path) -> Result<()> {
        let mut item = Item {
            source,
            path: file.into(),
            updated: modified(file),
            ..Item::default()
        };
        let header = if source == "omp" {
            if file.extension().is_none_or(|ext| ext != "jsonl") {
                // Canonical OMP archives use the root journal's timestamp and UUID.
                let filename = file.file_name().unwrap().to_string_lossy();
                let stem = filename.split('.').next().unwrap();
                if let Some((_, id)) = stem.rsplit_once('_').filter(|(_, id)| id.len() == 36) {
                    item.external = id.into();
                } else {
                    let api = archive::Api::load()?;
                    let raw = filename.contains(".jsonl.");
                    let mut bundle = api.open(file, raw)?;
                    let mut found = false;
                    while let Some(member) = bundle.next()? {
                        let Some(path) = omp::member_path(file, &member, raw)? else {
                            continue;
                        };
                        let (v, _) =
                            omp::header(&mut BufReader::new(&mut bundle), &mut Vec::new(), &mut 0)?;
                        let mut journal = Item {
                            source,
                            path,
                            external: text(&v, "id").into(),
                            ..Item::default()
                        };
                        self.register(store, &mut journal);
                        found = true;
                    }
                    if !found {
                        return Err("Archive has no session journal".into());
                    }
                    return Ok(());
                }
                if let Some(stem) = [
                    ".tar.zst",
                    ".tar.gz",
                    ".tar",
                    ".tgz",
                    ".jsonl.zst",
                    ".jsonl.gz",
                ]
                .into_iter()
                .find_map(|ext| filename.strip_suffix(ext))
                {
                    item.path = file.with_file_name(format!("{stem}.jsonl"));
                }
                self.register(store, &mut item);
                return Ok(());
            }
            let mut reader = BufReader::new(fs::File::open(file)?);
            let (header, title) = omp::header(&mut reader, &mut Vec::new(), &mut 0)?;
            item.external = text(&header, "id").into();
            item.title = title;
            item.cwd = text(&header, "cwd").into();
            item.parent = omp::parent(&header, file, false);
            header
        } else {
            let (external, header) = native::identity(source, file)?;
            item.external = external;
            item.cwd = text(&header, "cwd").into();
            item.parent = native::parent(source, &item.external, &header);
            header
        };
        if self.register(store, &mut item)
            && !(source == "codex"
                && item.parent.is_empty()
                && !header["source"]["subagent"].is_null())
        {
            self.add(
                item,
                header["previousSessionFiles"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice),
            );
        }
        Ok(())
    }
}

// A crashed OMP task can end at a tool call. Probe writer ownership without claiming it.
pub(super) fn task_leases<'a>(items: impl Iterator<Item = &'a Item>) -> Result<HashSet<String>> {
    let ids: Vec<_> = items
        .filter(|i| i.check_writer)
        .map(|i| i.external.as_str())
        .collect();
    let mut busy = HashSet::new();
    for chunk in ids.chunks(512) {
        let out = std::process::Command::new("omp")
            .args(["session", "lease", "--json", "--"])
            .args(chunk)
            .output()?;
        if !out.status.success() {
            return Err("OMP could not confirm task ownership".into());
        }
        let mut leases: Value = serde_json::from_slice(&out.stdout)?;
        for field in ["held", "unknown"] {
            busy.extend(serde_json::from_value::<Vec<String>>(leases[field].take())?);
        }
    }
    Ok(busy)
}

fn describe(item: &mut Item, omp_index: Option<&Connection>) -> Result<()> {
    if item.source == "paseo" {
        return Ok(());
    }
    if provider(item.source) != "agy" {
        if item.source == "omp"
            && let Some(db) = omp_index
        {
            item.steps = db
                .query_row(
                    "SELECT messages FROM files WHERE path=? AND session_id=?",
                    params![item.path.to_string_lossy(), item.external],
                    |r| r.get(0),
                )
                .unwrap_or_default();
        }
        item.version = stamp(&item.path)?;
        if item.owner.is_none() || item.parent.is_empty() && item.steps == 0 {
            read_messages(item)?;
        }
        if item.owner.is_none() && stamp(&item.path)? != item.version {
            item.running = true;
        } else if item.source == "omp"
            && item.running
            && item.owner.is_none()
            && !item.parent.is_empty()
        {
            item.check_writer = true;
        }
        if item.running && item.owner.is_none() && !item.check_writer {
            item.blocked = Some(format!(
                "Pause this session in {} first, then rescan",
                name(item.source)
            ));
        }
    }
    if (item.parent.is_empty() || item.running && !item.check_writer)
        && !Path::new(&item.cwd).is_dir()
    {
        item.blocked = Some("The original working directory is unavailable".into());
    }
    if item.title.is_empty() {
        item.title = format!(
            "{} · {}",
            name(item.source),
            item.external.chars().take(12).collect::<String>()
        );
    }
    Ok(())
}

fn read_messages(item: &mut Item) -> Result<()> {
    let mut reader = BufReader::new(fs::File::open(&item.path)?);
    let (mut buf, mut line) = (Vec::new(), 0);
    let indexed = item.steps > 0;
    let tail = if item.parent.is_empty() {
        256 * 1024
    } else {
        64 * 1024
    };
    if (indexed || !item.parent.is_empty() && item.source == "omp")
        && reader.get_ref().metadata()?.len() > tail
    {
        reader.seek(SeekFrom::End(-(tail as i64)))?;
        std::io::BufRead::read_until(&mut reader, b'\n', &mut buf)?;
    }
    let mut running = true;
    while let Some(v) = omp::next(&mut reader, &mut buf, &mut line)? {
        let p = if item.source == "codex" {
            &v["payload"]
        } else {
            &v["message"]
        };
        if item.cwd.is_empty() {
            item.cwd = text(&v, "cwd").into();
        }
        if !text(p, "model").is_empty() {
            item.model = text(p, "model").into();
        }
        if v["type"] == "model_change" {
            item.model = text(&v, "model").into();
        }
        if item.owner.as_ref().is_none_or(|m| m.title.is_empty())
            && let Some(name) = v["customTitle"].as_str().or_else(|| v["title"].as_str())
        {
            item.title = name.into();
        }
        if v["type"] == "event_msg" {
            match text(p, "type") {
                "task_started" => running = true,
                "task_complete" | "turn_aborted" => running = false,
                _ => (),
            }
        }
        if matches!(text(p, "role"), "user" | "assistant") {
            if !indexed {
                item.steps += 1;
            }
            if item.title.is_empty() && p["role"] == "user" {
                let mut s = String::new();
                omp::append_content(&mut s, &p["content"]);
                item.title = title(&s);
            }
            match item.source {
                "codex" if p["phase"] == "final_answer" => running = false,
                "codex" if p["role"] == "user" => running = true,
                "codex" => (),
                "claude" => {
                    running = p["role"] != "assistant"
                        || !matches!(
                            text(p, "stop_reason"),
                            "end_turn" | "max_tokens" | "stop_sequence" | "refusal"
                        )
                }
                _ => {
                    running = p["role"] != "assistant"
                        || !matches!(
                            text(p, "stopReason"),
                            "stop" | "length" | "error" | "aborted" | "cancelled" | "interrupted"
                        )
                }
            }
        }
    }
    if item.owner.is_none() {
        item.running = running;
    }
    Ok(())
}
