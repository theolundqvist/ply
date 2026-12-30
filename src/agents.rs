use crate::{daemon::cancel, workdir::Workdir, *};
use rusqlite::TransactionBehavior;

pub(crate) struct Args {
    pub words: Vec<String>,
    pub flags: std::collections::BTreeMap<String, String>,
}
impl Args {
    pub fn parse(raw: &[String]) -> Result<Self> {
        let mut flags = std::collections::BTreeMap::new();
        let mut words = vec![];
        let mut iter = raw.iter();
        while let Some(s) = iter.next() {
            let flag = match s.as_str() {
                "--" => {
                    words.extend(iter.cloned());
                    break;
                }
                "-m" => "model",
                "-e" => "effort",
                v if v.starts_with("--") => &v[2..],
                _ => {
                    words.push(s.clone());
                    continue;
                }
            };
            let v = match flag {
                "steer" | "interrupt" | "queue" | "root" | "detach" | "attention" | "all"
                | "auto" | "left" | "up" | "right" | "down" | "pane" | "notify" | "mine"
                | "unread" => String::new(),
                "key" | "title" | "by" | "agent" | "cron" | "every" | "at" | "kind" | "model"
                | "effort" | "cwd" | "after" | "before" | "limit" | "tail" | "offset" | "image"
                | "enable" | "default" | "cursor" | "from" | "layout" => iter
                    .next()
                    .ok_or_else(|| format!("missing value for {s}"))?
                    .clone(),
                _ => {
                    return Err(
                        format!("unknown option {s}; use -- before literal arguments").into(),
                    );
                }
            };
            if flags.insert(flag.to_string(), v).is_some() {
                return Err(format!("duplicate option {s}").into());
            }
        }
        Ok(Self { words, flags })
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.flags.get(key).map(String::as_str)
    }
    pub fn has(&self, key: &str) -> bool {
        self.flags.contains_key(key)
    }
    fn number(&self, key: &str, default: i64) -> Result<i64> {
        let n = self
            .get(key)
            .map(str::parse)
            .transpose()?
            .unwrap_or(default);
        if n < 0 {
            return Err(format!("negative {key}").into());
        }
        Ok(n)
    }
    pub fn text(&self, from: usize) -> Result<String> {
        let s = self.words.get(from..).unwrap_or_default().join(" ");
        if s.trim().is_empty() {
            return Err("missing text".into());
        }
        Ok(s)
    }
    pub fn first(&self) -> Result<&str> {
        Ok(self.words.first().ok_or("expected an agent or ID")?)
    }
    pub fn scope(
        &self,
        c: &Connection,
        caller: Option<&str>,
        global: bool,
    ) -> Result<Option<String>> {
        if self.has("by") {
            return Ok(Some(resolve(c, self.get("by").unwrap())?));
        }
        if self.has("mine") {
            return Ok(Some(caller.ok_or("--mine requires an agent")?.into()));
        }
        Ok(if global || self.has("all") {
            None
        } else {
            caller.map(str::to_owned)
        })
    }
}
pub(crate) fn address<'a>(c: &Connection, id: &'a str) -> Result<&'a str> {
    if id.len() <= 8 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(id);
    }
    let mut query = c.prepare_cached("SELECT 1 FROM agents WHERE id GLOB ? AND id<>? LIMIT 1")?;
    for n in 8..id.len() {
        if !query.exists((format!("{}*", &id[..n]), id))? {
            return Ok(&id[..n]);
        }
    }
    Ok(id)
}

pub fn resolve(c: &Connection, x: &str) -> Result<String> {
    if x.is_empty() {
        return Err("empty identifier".into());
    }
    if let Some(id) = c
        .query_row("SELECT id FROM agents WHERE id=?", [x], |r| r.get(0))
        .optional()?
    {
        return Ok(id);
    }
    let mut ids = Vec::new();
    if x.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut s = c.prepare_cached("SELECT id FROM agents WHERE id GLOB ? LIMIT 2")?;
        ids = s
            .query_map([format!("{x}*")], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    if ids.is_empty() {
        let mut s =
            c.prepare_cached("SELECT id FROM agents WHERE title=? COLLATE NOCASE LIMIT 2")?;
        ids = s
            .query_map([x], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    match ids.len() {
        1 => Ok(ids.pop().unwrap()),
        0 => Err(format!("agent not found: {x}").into()),
        _ => Err(format!("ambiguous agent: {x}; use a longer ID").into()),
    }
}
pub fn rows(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Value> {
    let mut stmt = c.prepare_cached(sql)?;
    let mut rs = stmt.query(p)?;
    let mut out = vec![];
    while let Some(r) = rs.next()? {
        out.push(row_value(r)?);
    }
    Ok(Value::Array(out))
}

pub(crate) fn row_value(r: &rusqlite::Row<'_>) -> Result<Value> {
    let mut fields = serde_json::Map::new();
    for i in 0..r.as_ref().column_count() {
        let name = r.as_ref().column_name(i)?;
        use rusqlite::types::ValueRef as V;
        let value = match r.get_ref(i)? {
            V::Integer(n)
                if matches!(
                    name,
                    "attention" | "enabled" | "detached" | "pty" | "folded"
                ) =>
            {
                (n != 0).into()
            }
            V::Integer(n) => n.into(),
            V::Real(n) => n.into(),
            V::Text(t) if name == "data" => serde_json::from_slice(t)?,
            V::Text(t) if name == "model" => registry::model_id(std::str::from_utf8(t)?)
                .into_owned()
                .into(),
            V::Text(t) => std::str::from_utf8(t)?.into(),
            V::Null if name == "published_revision" => continue,
            V::Null => Value::Null,
            V::Blob(_) => return Err("unexpected binary column".into()),
        };
        fields.insert(name.into(), value);
    }
    Ok(Value::Object(fields))
}
static SUMMARY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!(
    "a.id,a.title,a.cwd,a.model,a.effort,a.parent,a.creator,a.state,a.status,a.attention,a.updated,a.created,a.source,
 (SELECT count(*) FROM agents b WHERE b.parent=a.id AND b.state='running') running_children,
 (SELECT count(*) FROM jobs j WHERE j.owner=a.id AND j.state IN ('starting','running')) running_jobs,
 (SELECT count(*) FROM automations t WHERE t.owner=a.id AND t.enabled=1) automations,
 (SELECT substr(body,1,240) FROM events WHERE agent=a.id AND kind IN ('user','assistant','shell','tool_call','error') AND {} ORDER BY seq DESC LIMIT 1) activity",
    desktop::PUBLIC_EVENT
));
fn listing(c: &Connection, scope: Option<&str>, only: Option<&str>, a: &Args) -> Result<Value> {
    let filter = if only.is_some() {
        "a.id=?1"
    } else if scope.is_some() {
        "a.creator=?1"
    } else {
        "?1 IS NULL"
    };
    rows(
        c,
        &format!(
            "SELECT {} FROM agents a WHERE {filter} {} ORDER BY updated DESC,id LIMIT ?2 OFFSET ?3",
            *SUMMARY,
            if a.has("unread") {
                "AND a.attention=1"
            } else {
                ""
            }
        ),
        params![
            only.or(scope),
            a.number("limit", 100)?,
            a.number("offset", 0)?
        ],
    )
}
fn search(c: &Connection, a: &Args, caller: Option<&str>) -> Result<Value> {
    let q = a.text(0)?;
    let scope = a.scope(c, caller, true)?;
    let kind = a.get("kind").unwrap_or("");
    if !matches!(kind, "" | "title" | "user" | "assistant" | "tool_call") {
        return Err("search kind must be title, user, assistant or tool_call".into());
    }
    let long = q.chars().nth(2).is_some();
    let mut sql = String::from(
        "SELECT id,title,state,updated,NULL seq,'title' kind,title snippet FROM agents WHERE (?1 IS NULL OR creator=?1) AND ?2 IN ('','title') AND instr(lower(title),lower(?3))>0",
    );
    if kind != "title" {
        sql.push_str(" UNION ALL SELECT a.id,a.title,a.state,a.updated,e.seq,CASE WHEN e.kind='shell' THEN 'tool_call' ELSE e.kind END,");
        if long {
            sql.push_str("snippet(search,0,'','','…',32) FROM search JOIN events e ON e.seq=search.rowid JOIN agents a ON a.id=e.agent WHERE search MATCH ?4")
        } else {
            sql.push_str("substr(e.body,max(1,instr(lower(e.body),lower(?3))-48),140) FROM searchable s JOIN events e ON e.seq=s.seq JOIN agents a ON a.id=e.agent WHERE instr(lower(e.body),lower(?3))>0")
        }
        sql.push_str(" AND (?1 IS NULL OR a.creator=?1) AND (?2='' OR e.kind=?2 OR (?2='tool_call' AND e.kind='shell'))");
    }
    sql.push_str(" ORDER BY updated DESC,seq DESC LIMIT ?5 OFFSET ?6");
    rows(
        c,
        &sql,
        params![
            scope,
            kind,
            q,
            format!("\"{}\"", q.replace('"', "\"\"")),
            a.number("limit", 50)?,
            a.number("offset", 0)?
        ],
    )
}
const MODELS: &str = "neon,astra,fable,opus,sonnet,sol";
fn setting(c: &Connection, key: &str, default: &str) -> Result<String> {
    Ok(
        c.query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or_else(|| default.into()),
    )
}
fn models(c: &Connection, a: &Args) -> Result<Value> {
    let enabled = a
        .get("enable")
        .map(str::to_owned)
        .unwrap_or(setting(c, "enabled", MODELS)?);
    let selected = a
        .get("default")
        .map(str::to_owned)
        .unwrap_or(setting(c, "default", "astra")?);
    let selected = registry::model_id(&selected);
    let mut list = Vec::new();
    for model in enabled.split(',').map(registry::model_id) {
        if !list.contains(&model) {
            list.push(model);
        }
    }
    if a.has("enable") || a.has("default") {
        if !list.contains(&selected) {
            return Err("select a default from enabled models".into());
        }
        for model in &list {
            if !MODELS.split(',').any(|id| id == model.as_ref())
                && !crate::catalog::known(c, model)?
            {
                return Err(format!(
                    "unknown model: {model}; list available models with ply catalog"
                )
                .into());
            }
        }
        c.execute(
            "INSERT OR REPLACE INTO settings VALUES ('enabled',?),('default',?)",
            (list.join(","), selected.as_ref()),
        )?;
    }
    Ok(json!({"enabled":list,"default":selected,"models":crate::catalog::names()}))
}
pub fn selection(c: &Connection, a: &Args, explicit: bool) -> Result<(String, String)> {
    if explicit && (!a.has("model") || !a.has("effort")) {
        return Err("specify both -m MODEL and -e EFFORT".into());
    }
    let model = match a.get("model") {
        Some(m) => registry::model_id(m).into_owned(),
        None => registry::model_id(&setting(c, "default", "astra")?).into_owned(),
    };
    let effort = a.get("effort").unwrap_or("high");
    if !setting(c, "enabled", MODELS)?
        .split(',')
        .any(|m| registry::model_id(m) == model)
        && !crate::catalog::known(c, &model)?
    {
        return Err(format!("model not enabled: {model}").into());
    }
    if !matches!(effort, "auto" | "low" | "medium" | "high" | "xhigh") {
        return Err("invalid effort".into());
    }
    Ok((model, effort.into()))
}
fn model_reply(c: &Connection, id: &str) -> Result<Value> {
    let mut stmt = c.prepare_cached(
        "SELECT a.id,a.model,a.effort,h.target handoff,h.effort handoff_effort,h.seq handoff_seq
         FROM agents a LEFT JOIN model_handoffs h ON h.agent=a.id WHERE a.id=?",
    )?;
    let mut rows = stmt.query([id])?;
    row_value(rows.next()?.ok_or("agent not found")?)
}

fn change_model(c: &Connection, id: &str, a: &Args, req: &Value) -> Result<Value> {
    let (current, state, seq, pending): (String, String, Option<i64>, Option<String>) = c
        .query_row(
            "SELECT a.model,a.state,h.seq,h.target FROM agents a
         LEFT JOIN model_handoffs h ON h.agent=a.id WHERE a.id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    if let Some(expected) = req.get("handoff_seq")
        && seq != Some(expected.as_i64().ok_or("invalid handoff sequence")?)
    {
        return model_reply(c, id);
    }
    let (model, effort) = selection(c, a, true)?;
    let changing = registry::model_id(&current) != model;
    let automatic = changing
        && req["instant"] != true
        && !matches!(state.as_str(), "killed" | "killing" | "error");
    if automatic && pending.as_deref() == Some(model.as_str()) {
        c.execute(
            "UPDATE model_handoffs SET effort=? WHERE agent=?",
            (&effort, id),
        )?;
        return model_reply(c, id);
    }
    if seq.is_some() {
        c.execute("DELETE FROM model_handoffs WHERE agent=?", [id])?;
        if state == "running" {
            daemon::handoff::cancel_preparation(id);
        } else {
            cancel(id);
        }
    }
    if changing {
        c.execute("DELETE FROM context_wakes WHERE agent=?", [id])?;
        daemon::cancel_cleanup(id);
    }
    if automatic
        && (state == "running"
            || c.prepare_cached("SELECT 1 FROM agent_prompts WHERE agent=?")?
                .exists([id])?)
    {
        c.execute(
            "INSERT INTO model_handoffs(agent,target,effort) VALUES(?,?,?)",
            (id, &model, &effort),
        )?;
        c.execute("UPDATE agents SET updated=? WHERE id=?", (now(), id))?;
    } else {
        let stored = if changing { &model } else { &current };
        c.execute(
            "UPDATE agents SET model=?1,effort=?2,
             resolved_effort=CASE WHEN model=?1 AND effort=?2 THEN resolved_effort END WHERE id=?3",
            (stored, &effort, id),
        )?;
    }
    model_reply(c, id)
}

fn new_id(c: &Connection) -> Result<String> {
    let mut query = c.prepare_cached("SELECT 1 FROM agents WHERE id GLOB ? LIMIT 1")?;
    loop {
        let mut key = id();
        key.truncate(8);
        if !query.exists([format!("{key}*")])? {
            return Ok(key);
        }
    }
}

pub fn create(
    c: &Connection,
    creator: Option<&str>,
    dir: &Workdir,
    model: &str,
    effort: &str,
    title: Option<&str>,
    independent: bool,
) -> Result<String> {
    let cwd = dir.path.as_str();
    let key = new_id(c)?;
    let t = now();
    let label = title
        .unwrap_or_else(|| {
            std::path::Path::new(cwd)
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("WORKSPACE")
        })
        .trim();
    if label.is_empty() {
        return Err("empty title".into());
    }
    c.execute("INSERT INTO agents(id,title,title_source,cwd,model,effort,parent,creator,created,updated) VALUES(?,?,?,?,?,?,?,?,?,?)",params![key,if title.is_none(){label.to_uppercase()}else{label.into()},if title.is_none(){"auto"}else{"manual"},cwd,model,effort,creator.filter(|_|!independent),creator,t,t])?;
    if let Some(notice) = &dir.notice {
        crate::emit(c, &key, "notice", notice, None)?;
    }
    Ok(key)
}
pub(crate) fn alive(c: &Connection, agent: &str) -> Result<()> {
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agents WHERE id=? AND state NOT IN ('killing','killed'))",
        [agent],
        |r| r.get::<_, bool>(0),
    )? {
        return Err("agent not active".into());
    }
    Ok(())
}
fn resume(c: &Connection, id: &str) -> Result<bool> {
    Ok(c.execute(
        "UPDATE agents SET state='idle',updated=?1
         WHERE id=?2 AND state IN ('killed','error','interrupted')
         AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=?2 AND state='running')",
        (now(), id),
    )? != 0)
}
fn send(
    c: &Connection,
    target: &str,
    text: &str,
    caller: Option<&str>,
    a: &Args,
    key: &str,
    req: &Value,
) -> Result<Value> {
    let mode = if a.has("interrupt") {
        "interrupt"
    } else if a.has("steer")
        && c.query_row(
            "SELECT state='running' FROM agents WHERE id=?",
            [target],
            |r| r.get::<_, bool>(0),
        )?
    {
        "steer"
    } else {
        "queue"
    };
    let mut attachments = req["attachments"].as_array().cloned().unwrap_or_default();
    if let Some(path) = a.get("image") {
        let path = PathBuf::from(req["cwd"].as_str().unwrap_or(".")).join(path);
        attachments.push(snapshot(&path, media::image_file(&path)?)?);
    }
    let data = json!({"mode":mode,"sender":caller,"attachments":attachments});
    if caller.is_none() {
        crate::panes::reopen_chat(c, target, None)?;
    }
    let seq = deliver(c, target, text, mode, key, data)?;
    crate::import::continue_children(c, target, key, text)?;
    Ok(json!({"id":target,"seq":seq,"key":key,"accepted":true}))
}
fn transcript(c: &Connection, id: &str, a: &Args) -> Result<Value> {
    if a.has("tail") && a.has("limit") {
        return Err("choose --tail for the last events or --limit for a page".into());
    }
    let order = if a.has("after") && !a.has("tail") {
        "ASC"
    } else {
        "DESC"
    };
    let mut log = rows(
        c,
        &format!(
            "SELECT e.seq,e.kind,e.body,e.data,e.time,i.state delivery,
             CASE WHEN e.kind='assistant' THEN (SELECT max(revision) FROM revisions WHERE seq=e.seq) END published_revision
             FROM events e LEFT JOIN inbox i ON e.seq=i.seq WHERE e.agent=? AND e.seq>? AND e.seq<? ORDER BY e.seq {order} LIMIT ?"
        ),
        params![
            id,
            a.number("after", 0)?,
            a.number("before", i64::MAX)?,
            a.number("tail", a.number("limit", 100)?)?
        ],
    )?;
    if order == "DESC" {
        log.as_array_mut().unwrap().reverse();
    }
    Ok(log)
}
fn tree(c: &Connection, root: &str) -> Result<Value> {
    rows(
        c,
        &format!(
            "WITH RECURSIVE tree(id,depth) AS (SELECT ?1,0 UNION ALL SELECT a.id,t.depth+1 FROM agents a JOIN tree t ON a.parent=t.id) SELECT {},tree.depth FROM tree JOIN agents a ON a.id=tree.id ORDER BY depth,updated DESC", *SUMMARY
        ),
        [root],
    )
}
pub fn kill(c: &Connection, id: &str, why: &str, by: Option<&str>) -> Result<Vec<String>> {
    let mut stmt=c.prepare("WITH RECURSIVE family(id) AS (SELECT ? UNION SELECT a.id FROM agents a JOIN family ON a.parent=family.id) SELECT id,state FROM family JOIN agents USING(id)")?;
    let family = stmt
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    let (mut helpers, mut working, mut record) = (0, 0, None);
    for (target, state) in &family {
        if !matches!(state.as_str(), "killing" | "killed") {
            helpers += usize::from(target != id);
            working += usize::from(state == "running");
            c.execute("UPDATE agents SET state='killing' WHERE id=?", [target])?;
            let data = json!({"root":id,"by":by,"state":state});
            record = Some(emit(c, target, "killed", why, Some(&data))?);
        }
        c.execute("DELETE FROM model_handoffs WHERE agent=?", [target])?;
        c.execute("DELETE FROM context_wakes WHERE agent=?", [target])?;
        c.execute(
            "UPDATE inbox SET state='cancelled' WHERE agent=? AND state IN ('pending','held')",
            [target],
        )?;
        c.execute(
            "UPDATE automations SET enabled=0 WHERE owner=? OR target=?",
            (target, target),
        )?;
    }
    let ids: Vec<String> = family.into_iter().map(|(id, _)| id).collect();
    let members = serde_json::to_string(&ids)?;
    if let Some(record) = record {
        let title: String =
            c.query_row("SELECT title FROM agents WHERE id=?", [id], |r| r.get(0))?;
        let address = address(c, id)?;
        let mut notice = format!("{title} ({address}) was killed");
        if helpers > 0 {
            let plural = if helpers == 1 { "" } else { "s" };
            notice.push_str(&format!(" with {helpers} helper{plural}"));
        }
        notice.push_str(&format!(
            ", {working} mid-turn: {why}. Its unfinished work has stopped. Read with ply agent logs {address}"
        ));
        let mut stmt = c.prepare(
            "SELECT id FROM agents WHERE state NOT IN ('killing','killed') AND id IS NOT ?2 AND id IN (
                 SELECT parent FROM agents WHERE id=?1 UNION SELECT creator FROM agents WHERE id=?1
                 UNION SELECT owner FROM subscriptions WHERE target IN (SELECT value FROM json_each(?3)))",
        )?;
        let owners = stmt
            .query_map((id, by, &members), |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for owner in owners {
            // A creator the user already closed must not reopen just to hear this.
            if !lifetime::dormant_root(c, &owner, id)? {
                enqueue(
                    c,
                    &owner,
                    &notice,
                    "queue",
                    &format!("killed:{record}:{owner}"),
                    Some(id),
                )?;
            }
        }
    }
    c.execute(
        "DELETE FROM subscriptions WHERE owner IN (SELECT value FROM json_each(?1)) OR target IN (SELECT value FROM json_each(?1))",
        [members],
    )?;
    Ok(ids)
}
pub fn finish_kill(c: &Connection, targets: &[String]) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    for id in targets {
        cancel(id);
    }
    let ids = serde_json::to_string(targets)?;
    jobs::stop_owned(c, &ids)?;
    for id in targets {
        crate::process_group::kill(id)?;
    }
    c.execute("UPDATE agents SET state='killed' WHERE state='killing' AND id IN (SELECT value FROM json_each(?))", [&ids])?;
    daemon::dispatch();
    Ok(())
}
pub(crate) fn enqueue_placement(c: &Connection, data: Value) -> Result<i64> {
    c.execute("INSERT INTO placements(data) VALUES(?)", [data.to_string()])?;
    Ok(c.last_insert_rowid())
}
fn place(
    c: &Connection,
    caller: Option<&str>,
    cwd: &str,
    tab: Option<&str>,
    ids: &[String],
    direction: Option<&str>,
    layout: Option<&str>,
) -> Result<Value> {
    if tab.is_some_and(|t| t.trim().is_empty() || t.chars().any(char::is_control)) {
        return Err("invalid tab title".into());
    }
    let data = json!({"caller":caller,"cwd":cwd,"tab":tab,"direction":direction,"layout":layout,"agents":ids});
    let queued = enqueue_placement(c, data)?;
    Ok(json!({"queued":queued,"agents":ids,"tab":tab,"direction":direction,"layout":layout}))
}

pub(crate) fn receipt(c: &Connection, key: &str, signature: &str) -> Result<Option<Value>> {
    if let Some((matches, response)) = c
        .query_row(
            "SELECT request=?, response FROM receipts WHERE key=?",
            (signature, key),
            |r| Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        if !matches {
            return Err("request key conflict".into());
        }
        return Ok(Some(serde_json::from_str(&response)?));
    }
    Ok(None)
}

pub fn handle(
    connection: &mut Connection,
    req: &Value,
    raw: &[String],
    socket: &UnixStream,
) -> Result<Value> {
    let c = &*connection;
    let op = req["op"].as_str().ok_or("missing operation")?;
    let a = Args::parse(raw)?;
    let caller = req["caller"].as_str();
    if matches!(op, "spawn" | "send") {
        for flag in a.flags.keys() {
            let valid = match flag.as_str() {
                "key" | "image" => true,
                "queue" | "steer" | "interrupt" => op == "send",
                "model" | "effort" | "cwd" | "title" | "root" | "detach" | "notify" | "pane"
                | "right" | "down" | "from" => op == "spawn",
                _ => false,
            };
            if !valid {
                return Err(format!(
                    "--{flag} is not valid for ply agent {op}; see ply agent {op} --help"
                )
                .into());
            }
        }
        if ["queue", "steer", "interrupt"]
            .iter()
            .filter(|flag| a.has(flag))
            .count()
            > 1
        {
            return Err("choose one of --queue, --steer or --interrupt".into());
        }
    }
    if a.has("tail") && op != "logs" {
        return Err("--tail requires ply agent logs".into());
    }
    if a.has("root") && op != "spawn" {
        return Err("--root requires ply agent spawn".into());
    }
    let layout = a.get("layout");
    if layout.is_some() && op != "tab" {
        return Err("--layout requires ply ui tab".into());
    }
    let mut directions = ["right", "down", "left", "up"]
        .into_iter()
        .filter(|d| a.has(d));
    let direction = directions.next();
    if directions.next().is_some() {
        return Err("choose one split direction".into());
    }
    if (direction.is_some() || a.has("from") || a.has("pane")) && !matches!(op, "spawn" | "pane") {
        return Err("pane placement requires ply agent spawn or ply ui open".into());
    }
    if a.has("pane") && (direction.is_some() || op == "pane") {
        return Err("use --pane alone or choose a split direction".into());
    }
    if a.has("from") && direction.is_none() {
        return Err("--from requires --right or --down".into());
    }
    let cwd = req["cwd"].as_str().unwrap_or(".");
    let requested = a
        .get("cwd")
        .map(|dir| PathBuf::from(cwd).join(dir).to_string_lossy().into_owned());
    let cwd = requested.as_deref().unwrap_or(cwd);
    let target = || resolve(c, a.first()?);
    match op {
        "list" | "ls" => return listing(c, a.scope(c, caller, false)?.as_deref(), None, &a),
        "search" => return search(c, &a, caller),
        "tree" => {
            return tree(
                c,
                &resolve(
                    c,
                    a.words
                        .first()
                        .map(String::as_str)
                        .or(caller)
                        .ok_or("expected root")?,
                )?,
            );
        }
        "status" if a.words.is_empty() => {
            if a.has("attention") {
                return Err("supply status text with --attention".into());
            }
            let id = resolve(c, a.get("agent").or(caller).ok_or("supply --agent ID")?)?;
            let (status, attention): (String, bool) = c.query_row(
                "SELECT status,attention FROM agents WHERE id=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            return Ok(json!({"id":id,"status":status,"attention":attention}));
        }
        "logs" => return transcript(c, &target()?, &a),
        "wait" => return daemon::activity::wait(c, &target()?, req, socket),
        "show" => {
            let id = target()?;
            let mut v = listing(c, None, Some(&id), &Args::parse(&[])?)?;
            let mut item = v[0].take();
            item["children"] = rows(
                c,
                &format!("SELECT {} FROM agents a WHERE parent=? ORDER BY updated DESC", *SUMMARY),
                [&id],
            )?;
            item["jobs"] = rows(
                c,
                "SELECT id,state,command,pty,detached,owner,creator FROM jobs WHERE owner=?1 OR creator=?1 ORDER BY created DESC",
                [&id],
            )?;
            item["schedules"] = rows(
                c,
                "SELECT * FROM automations WHERE creator=?1 OR target=?1",
                [&id],
            )?;
            return Ok(item);
        }
        "automations" => return schedule::list(c, a.scope(c, caller, false)?.as_deref()),
        "models" if a.flags.is_empty() => return models(c, &a),
        _ => {}
    }
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let c = &*tx;
    let key = a.get("key").or(req["key"].as_str());
    let stored = (op == "kill" && key.is_some())
        || matches!(
            op,
            "send"
                | "spawn"
                | "pane"
                | "tab"
                | "dashboard"
                | "fork"
                | "schedule"
                | "compact"
                | "clear"
        );
    let mut signature = String::new();
    if stored {
        let key = key.ok_or("mutation requires a stable key")?;
        signature = if op == "spawn" && req["mobile_tab"].is_object() {
            json!([op, caller, raw, cwd, req["attachments"], req["mobile_tab"]])
        } else {
            json!([op, caller, raw, cwd, req["attachments"]])
        }
        .to_string();
        if let Some(response) = receipt(c, key, &signature)? {
            return Ok(response);
        }
    }
    if let Some(owner) = caller {
        alive(c, owner)?;
    }
    let target = || resolve(c, a.first()?);
    let session = |name: &str| -> Result<String> {
        if name == "self" {
            Ok(caller.ok_or("self requires a calling agent")?.to_owned())
        } else {
            resolve(c, name)
        }
    };
    let from = a.get("from").map(session).transpose()?;
    let anchor = from.as_deref().or(caller);
    let mut killed = vec![];
    let mut interrupt = None;
    let result = match op {
        "models" => models(c, &a)?,
        "dashboard" => {
            if a.words.len() != 1 || a.flags.keys().any(|k| k != "key") {
                return Err("expected ply ui dashboard /absolute/path.json".into());
            }
            let path = desktop::dashboard::path(a.first()?)?;
            let data = json!({"caller":caller,"cwd":cwd,"dashboard":path,"direction":"right"});
            let queued = enqueue_placement(c, data)?;
            json!({"queued":queued,"dashboard":path})
        }
        "tab" | "pane" => {
            let tab = (op == "tab").then(|| a.get("title").unwrap_or("New tab"));
            if a.flags.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "key" | "right" | "down" | "left" | "up" | "from"
                ) && !(op == "tab" && matches!(k.as_str(), "title" | "layout"))
            }) {
                return Err(
                    "expected ply ui open ID... or ply ui tab [--title TITLE] [ID...]".into(),
                );
            }
            let mut ids = Vec::new();
            for name in &a.words {
                let id = session(name)?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            if let Some(style) = layout
                && (ids.is_empty() || !matches!(style, "grid" | "stack" | "row"))
            {
                return Err(
                    "expected --layout grid|stack|row ID...; use ply ui split for individual splits"
                        .into(),
                );
            }
            if tab.is_none() && direction.is_none() && ids.is_empty() {
                return Err("expected ply ui open ID...".into());
            }
            if direction.is_some() && ids.iter().any(|id| Some(id.as_str()) == anchor) {
                return Err("cannot split a pane with itself".into());
            }
            place(c, anchor, cwd, tab, &ids, direction, layout)?
        }
        "spawn" => {
            if a.has("root") && a.has("detach") {
                return Err("--detach is an alias for --root; specify only --root".into());
            }
            let (model, effort) = selection(c, &a, caller.is_some())?;
            let root = caller.is_none() || a.has("root") || a.has("detach");
            let dir = workdir::ensure(cwd);
            let cwd = dir.path.as_str();
            let id = create(c, caller, &dir, &model, &effort, a.get("title"), root)?;
            if let Some(target) = req.get("mobile_tab") {
                let split = &target["split"];
                let session = |v: &Value| {
                    v.as_str().is_some_and(|s| {
                        matches!(s.len(), 8 | 32) && s.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                };
                let valid_anchor = target.as_object().is_some_and(|o| o.len() == 1)
                    && (split.is_u64() || session(split) || session(&target["clear"]));
                if caller.is_some()
                    || a.has("pane")
                    || direction.is_some()
                    || req.get("desktop_pane").is_some()
                    || !(target == "new" || target.is_u64() || valid_anchor)
                {
                    return Err("invalid mobile tab".into());
                }
                let mut placement = json!({"mobile_tab":target,"agents":[id],"tab":"New tab",
                    "cwd":cwd,"project":req["mobile_project"] == true});
                // Older desktops already support directional placement by agent. This is
                // a layout anchor only: the new chat remains an independent root.
                if split.is_string() {
                    placement["caller"] = split.clone();
                    placement["direction"] = "right".into();
                    placement["tab"] = Value::Null;
                }
                enqueue_placement(c, placement)?;
            } else if req["desktop_pane"] == true {
                crate::lifetime::spawning(c, &id)?;
            }
            if a.has("pane") || direction.is_some() {
                place(
                    c,
                    anchor,
                    cwd,
                    None,
                    std::slice::from_ref(&id),
                    direction,
                    None,
                )?;
            } else if root && req["desktop_pane"] != true {
                c.execute("INSERT INTO background_roots VALUES(?)", [&id])?;
            }
            if a.has("notify") {
                subscribe(c, caller.ok_or("--notify requires a calling agent")?, &id)?;
            }
            let mut receipt = if a.words.is_empty() {
                json!({"id":id})
            } else {
                send(c, &id, &a.text(0)?, caller, &a, key.unwrap(), req)?
            };
            if let Some(notice) = dir.notice {
                receipt["cwd_notice"] = notice.into();
            }
            receipt
        }
        "clear" => {
            if caller.is_some() {
                return Err("clear is only available from the app".into());
            }
            let id = target()?;
            let queued = enqueue_placement(c, json!({"mobile_tab":{"clear":id},"agents":[]}))?;
            json!({"id":id,"queued":queued})
        }
        "compact" => {
            let id = target()?;
            let method = a.words.get(1).map_or("manual", String::as_str);
            if a.words.len() > 2 || !matches!(method, "manual" | "soft") {
                return Err("usage: ply context compact ID [manual|soft]".into());
            }
            let command = if method == "soft" {
                "/compact soft"
            } else {
                "/compact"
            };
            let seq = deliver(
                c,
                &id,
                command,
                "queue",
                key.unwrap(),
                json!({"compact":method,"mode":"queue","sender":caller}),
            )?;
            json!({"id":id,"seq":seq,"key":key,"accepted":true,"compact":method})
        }
        "send" => {
            let id = target()?;
            // Only a new user message can wake a stopped session. Keep this
            // after receipt lookup and in the same transaction as delivery.
            if let Some(sender) = caller {
                if lifetime::dormant_root(c, &id, sender)? {
                    return Err("Cannot message a dormant session. Read its history with ply agent logs or ask the user to reopen it.".into());
                }
            } else {
                resume(c, &id)?;
            }
            if a.has("interrupt") {
                interrupt = Some(id.clone());
            }
            send(c, &id, &a.text(1)?, caller, &a, key.unwrap(), req)?
        }
        "watch" => {
            let id = target()?;
            let owner = caller.ok_or("watch requires caller")?;
            if owner == id {
                return Err("cannot watch yourself".into());
            }
            subscribe(c, owner, &id)?;
            json!({"watching":id})
        }
        "stop" => {
            let id = target()?;
            c.execute("DELETE FROM context_wakes WHERE agent=?", [&id])?;
            let switching = c.execute("DELETE FROM model_handoffs WHERE agent=?", [&id])? != 0;
            if switching {
                c.execute(
                    "UPDATE agents SET state='interrupted' WHERE id=? AND state!='running'",
                    [&id],
                )?;
            }
            c.execute(
                "UPDATE inbox SET state='held' WHERE agent=?1 AND state='pending'
                 AND (?2 OR EXISTS(SELECT 1 FROM agents WHERE id=?1 AND state='running'))",
                (&id, switching),
            )?;
            interrupt = Some(id.clone());
            json!({"stopping":id})
        }
        "kill" => {
            let why = match caller {
                Some(by) => format!("agent {} ran ply agent kill", address(c, by)?),
                None => "the user killed it".into(),
            };
            killed = kill(c, &target()?, &why, caller)?;
            json!({"killed":killed})
        }
        "resume" => {
            let id = target()?;
            if !resume(c, &id)? {
                return Err("not stopped or cleanup still running".into());
            }
            if let Some(sender) = caller
                && lifetime::dormant_root(c, &id, sender)?
            {
                return Err("Cannot resume a session without an open pane. Read its history with ply agent logs, ask the user to reopen it, or continue the work in a new agent.".into());
            }
            c.execute(
                "UPDATE inbox SET state='pending' WHERE agent=? AND state='held'",
                [&id],
            )?;
            json!({"id":id})
        }
        "promote" | "detach" => {
            let id = target()?;
            c.execute("UPDATE agents SET parent=NULL WHERE id=?", [&id])?;
            if !crate::lifetime::ready(c, &id)? {
                crate::lifetime::spawning(c, &id)?;
            }
            json!({"id":id})
        }
        "model" => change_model(c, &target()?, &a, req)?,
        "cwd" => {
            let agent = caller.ok_or("ply agent cwd must run inside an agent")?;
            match a.words.as_slice() {
                [] => Value::String(c.query_row(
                    "SELECT cwd FROM agents WHERE id=?",
                    [agent],
                    |r| r.get(0),
                )?),
                [path] => {
                    let path = PathBuf::from(cwd).join(path).canonicalize()?;
                    if !path.is_dir() {
                        return Err("expected a working directory".into());
                    }
                    let path = path.to_str().ok_or("directory path must be UTF-8")?;
                    c.execute("UPDATE agents SET cwd=? WHERE id=?", (path, agent))?;
                    path.into()
                }
                _ => return Err("usage: ply agent cwd [DIR]".into()),
            }
        }
        "title" | "status" => {
            let id = resolve(c, a.get("agent").or(caller).ok_or("supply --agent ID")?)?;
            let text = a.text(0)?;
            if op == "title" {
                c.execute("UPDATE agents SET title=?,title_source='manual',updated=? WHERE id=? AND (NOT ? OR title_source='auto')",params![text.trim(),now(),id,a.has("auto")])?;
            } else {
                c.execute(
                    "UPDATE agents SET status=?,attention=?,updated=? WHERE id=?",
                    params![text, a.has("attention"), now(), id],
                )?;
            }
            json!({"id":id})
        }
        "fork" => {
            let src = target()?;
            let id = new_id(c)?;
            let title = a.get("title");
            let (cwd, model): (String, String) = c.query_row(
                "INSERT INTO agents(id,title,cwd,model,effort,parent,creator,created,updated)
                 SELECT ?,coalesce(?,title||' FORK'),cwd,model,effort,?,?,?,? FROM agents WHERE id=? RETURNING cwd,model",
                params![id,title,caller,caller,now(),now(),src], |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let canonical = registry::model_id(&model);
            if canonical != model {
                c.execute(
                    "UPDATE agents SET model=? WHERE id=?",
                    (canonical.as_ref(), &id),
                )?;
            }
            runtime::fork(c, &src, &id)?;
            json!({"id":id,"cwd":cwd})
        }
        "schedule" | "pause" | "enable" | "unschedule" => schedule::change(c, op, &a, caller, cwd)?,
        _ => return Err(format!("unknown operation: {op}").into()),
    };
    if stored {
        c.execute(
            "INSERT INTO receipts VALUES(?,?,?)",
            params![key, signature, result.to_string()],
        )?;
    }
    if let Some(id) = interrupt {
        let running = c.execute(
            "INSERT OR REPLACE INTO settings(key,value)
             SELECT 'stop:' || seq, '1' FROM inbox WHERE agent=? AND state='running'",
            [&id],
        )?;
        if op == "stop" || running != 0 {
            cancel(&id);
        }
    }
    tx.commit()?;
    finish_kill(connection, &killed)?;
    daemon::dispatch();
    Ok(result)
}
fn subscribe(c: &Connection, owner: &str, target: &str) -> Result<()> {
    c.execute("INSERT OR REPLACE INTO subscriptions(owner,target,after_seq) VALUES(?,?,coalesce((SELECT max(seq) FROM events WHERE agent=?),0))",(owner,target,target))?;
    Ok(())
}
