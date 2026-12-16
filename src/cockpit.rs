pub(crate) mod media;

use crate::{Connection, Result, daemon, enqueue, id, now};
use curl::easy::{Easy, List};
use rusqlite::TransactionBehavior;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

fn valid(owner: &str, repo: &str, number: &str) -> bool {
    !owner.is_empty()
        && owner.len() <= 39
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && !matches!(repo, "" | "." | "..")
        && repo.len() <= 100
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !number.is_empty()
        && !number.starts_with('0')
        && number.len() <= 10
        && number.bytes().all(|b| b.is_ascii_digit())
}

fn reference(key: &str) -> Option<(&str, u64)> {
    let (path, number) = key.split_once('#')?;
    let (owner, repo) = path.split_once('/')?;
    if !valid(owner, repo, number) {
        return None;
    }
    Some((path, number.parse().ok()?))
}

fn link(word: &str) -> Option<String> {
    let word = word.trim_matches(['.', ',', ':', ';', '!', '?', '*', '_', '~']);
    let native = word
        .strip_prefix("prcockpit://pr/")
        .or_else(|| word.strip_prefix("pr://"));
    let path = match native {
        Some(path) => path,
        None => {
            let (origin, path) = word.split_at_checked("https://github.com/".len())?;
            origin
                .eq_ignore_ascii_case("https://github.com/")
                .then_some(path)?
        }
    };
    let (owner, path) = path.split_once('/')?;
    let (repo, rest) = path.split_once('/')?;
    let number = if native.is_some() {
        rest
    } else {
        rest.strip_prefix("pull/")?.split(['/', '?', '#']).next()?
    };
    valid(owner, repo, number).then(|| format!("{owner}/{repo}#{number}"))
}

fn subscribe(
    c: &Connection,
    agent: &str,
    key: &str,
    registered: bool,
    state: Option<&str>,
) -> Result<()> {
    if !c
        .prepare_cached("SELECT 1 FROM agents WHERE id=? AND state NOT IN ('killing','killed')")?
        .exists([agent])?
    {
        return Ok(());
    }
    c.prepare_cached(
        "INSERT INTO cockpit_pr(key,registered) VALUES(?,?) ON CONFLICT(key) DO UPDATE
        SET registered=1 WHERE excluded.registered AND NOT registered",
    )?
    .execute((key, registered))?;
    c.prepare_cached("INSERT INTO cockpit_listeners(key,agent,state) VALUES(?,?,?) ON CONFLICT(key,agent) DO UPDATE
        SET state=excluded.state WHERE state IS NULL AND excluded.state IS NOT NULL")?.execute((key, agent, state))?;
    Ok(())
}

pub fn mention(c: &Connection, agent: &str, body: &str) -> Result<()> {
    if body.contains("://") {
        for key in body
            .split(|ch: char| ch.is_whitespace() || "<>()[]{}\"'`".contains(ch))
            .filter_map(link)
        {
            subscribe(c, agent, &key, false, None)?;
        }
    }
    Ok(())
}

fn invocation(command: &str) -> Option<&str> {
    let mut args = command.split_ascii_whitespace();
    let program = args.next()?;
    if program.contains('=')
        || program.rsplit('/').next()? != "pr-cockpit"
        || args.next()? != "listen"
    {
        return None;
    }
    let arg = args.next()?;
    let key = match arg.as_bytes().first()? {
        b'\'' => arg.strip_prefix('\'')?.strip_suffix('\'')?,
        b'"' => arg.strip_prefix('"')?.strip_suffix('"')?,
        _ => arg,
    };
    reference(key).map(|_| key)
}

pub fn listen(c: &Connection, agent: &str, command: &str) -> Result<()> {
    if !command.contains("pr-cockpit") {
        return Ok(());
    }
    let register = |segment: &str| match invocation(segment) {
        Some(key) => subscribe(c, agent, key, false, None),
        None => Ok(()),
    };
    let mut start = 0;
    let mut quote = None;
    let mut chars = command.char_indices();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '\\' if quote != Some('\'') => {
                let _ = chars.next();
            }
            _ if quote == Some(ch) => quote = None,
            _ if quote.is_some() => (),
            '\'' | '"' | '`' => quote = Some(ch),
            '<' if chars.as_str().starts_with('<') => return register(&command[start..i]),
            '#' if i == start || command.as_bytes()[i - 1].is_ascii_whitespace() => {
                register(&command[start..i])?;
                let _ = chars.find(|(_, c)| *c == '\n');
                start = command.len() - chars.as_str().len();
            }
            ';' | '\n' | '&' | '|' => {
                register(&command[start..i])?;
                start = i + 1;
            }
            _ => (),
        }
    }
    register(&command[start..])
}

const LIVE: &str = "SELECT p.agent FROM agent_panes p JOIN agents a ON a.id=p.agent
    WHERE p.deadline IS NULL AND a.state IN ('idle','running')
      AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=p.agent AND state='held')
      AND NOT EXISTS(SELECT 1 FROM inbox i JOIN settings s ON s.key='stop:'||i.seq
                     WHERE i.agent=p.agent AND i.state='running')
      AND NOT EXISTS(SELECT 1 FROM import_archives WHERE agent=p.agent)
      AND NOT EXISTS(SELECT 1 FROM import_moves WHERE agent=p.agent AND acked=0)";

#[derive(Deserialize)]
struct Paseo {
    mentions: HashMap<String, Vec<String>>,
    #[serde(default)]
    registered: HashSet<String>,
    #[serde(default)]
    states: HashMap<String, String>,
}

fn known(state: &str) -> bool {
    matches!(
        state,
        "open" | "draft" | "approved" | "merging" | "ordered" | "closed" | "merged"
    )
}

pub fn moved(c: &Connection) -> Result<()> {
    let roots = c
        .prepare(&format!(
            "SELECT substr(r.ref,7),m.agent FROM import_moves m
        JOIN import_refs r ON r.agent=m.agent JOIN agents a ON a.id=m.agent
        WHERE m.acked=1 AND a.parent IS NULL AND r.ref GLOB 'paseo:*' AND m.agent IN ({LIVE})"
        ))?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    if roots.is_empty() {
        return Ok(());
    }
    let Ok((_, home)) = crate::import::roots(None) else {
        return Ok(());
    };
    let Ok(bytes) = fs::read(home.join("pr-state-notices.json")) else {
        return Ok(());
    };
    let Ok(mut store) = serde_json::from_slice::<Paseo>(&bytes) else {
        return Ok(());
    };
    store.mentions.retain(|key, owners| {
        owners.retain(|owner| roots.contains_key(owner));
        !owners.is_empty() && reference(key).is_some()
    });
    if store.mentions.is_empty() {
        return Ok(());
    }
    let tx = rusqlite::Transaction::new_unchecked(c, TransactionBehavior::Immediate)?;
    for (key, owners) in store.mentions {
        let state = store
            .states
            .get(&key)
            .map(String::as_str)
            .filter(|s| known(s));
        for agent in owners.iter().filter_map(|owner| roots.get(owner)) {
            subscribe(&tx, agent, &key, store.registered.contains(&key), state)?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn request(http: &mut Easy, port: u16, path: &str, post: Option<&[u8]>) -> Result<Vec<u8>> {
    http.reset();
    http.proxy("")?;
    http.url(&format!("http://127.0.0.1:{port}{path}"))?;
    let detail = path.starts_with("/api/pr/") && post.is_none();
    let limit = if detail || path == "/api/inbox" {
        16 * 1024 * 1024
    } else {
        1024 * 1024
    };
    http.timeout(Duration::from_secs(if detail { 10 } else { 3 }))?;
    if let Some(body) = post {
        let mut headers = List::new();
        headers.append("Content-Type: application/json")?;
        http.http_headers(headers)?;
        http.post_fields_copy(body)?;
    }
    let mut bytes = Vec::new();
    {
        let mut transfer = http.transfer();
        transfer.write_function(|chunk| {
            if bytes.len() + chunk.len() > limit {
                return Ok(0);
            }
            bytes.extend_from_slice(chunk);
            Ok(chunk.len())
        })?;
        transfer.perform()?;
    }
    if !(200..300).contains(&http.response_code()?) {
        return Err("Cockpit unavailable".into());
    }
    Ok(bytes)
}

fn port() -> Result<u16> {
    Ok(env::var("COCKPIT_PORT").map_or(Ok(4820), |s| s.parse::<u16>())?)
}

// Use the existing mention/listen index, including sessions without a live pane.
// Prefer the focused session when a PR is shared, even if a different session
// was active more recently. Older clients omit the focus and get recency order.
pub(crate) fn session_prs(c: &Connection, focused: Option<&str>) -> Result<Value> {
    let mut stmt = c.prepare_cached(
        "WITH mentions AS (
            SELECT l.key, a.id, substr(a.title,1,120) title, a.updated,
                   row_number() OVER (PARTITION BY l.key COLLATE NOCASE
                                      ORDER BY a.id=?1 DESC,a.updated DESC,a.id) rank
            FROM cockpit_listeners l JOIN agents a ON a.id=l.agent
            WHERE a.state NOT IN ('killing','killed')
              AND NOT EXISTS(SELECT 1 FROM import_archives WHERE agent=a.id)
        ) SELECT key,id,title FROM mentions WHERE rank=1 ORDER BY id=?1 DESC,updated DESC,key LIMIT 500",
    )?;
    let entries = stmt.query_map([focused], |r| {
        Ok(json!({"key": r.get::<_, String>(0)?, "agent": r.get::<_, String>(1)?, "title": r.get::<_, String>(2)?}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Value::Array(entries))
}

pub(crate) fn inbox() -> Result<Value> {
    let bytes = request(&mut Easy::new(), port()?, "/api/inbox", None)?;
    let mut inbox: Value = serde_json::from_slice(&bytes)?;
    let viewer = inbox["viewerLogin"].take();
    let mut prs = inbox["prs"].take();
    for row in prs.as_array_mut().ok_or("Missing Cockpit inbox")? {
        let fields = row.as_object_mut().ok_or("Invalid Cockpit row")?;
        fields.retain(|name, _| {
            matches!(
                name.as_str(),
                "repo"
                    | "number"
                    | "title"
                    | "baseRef"
                    | "headRef"
                    | "updatedAt"
                    | "author"
                    | "state"
                    | "isDraft"
                    | "mergeable"
                    | "mergeStateStatus"
                    | "reviewDecision"
                    | "viewerReviewRequested"
                    | "viewerIsAuthor"
                    | "ciStatus"
                    | "unresolvedCount"
                    | "reviewScore"
                    | "reviewScoreStale"
                    | "approvedForSafeMerge"
                    | "autoMergeEnabled"
                    | "fixerAgentState"
                    | "fixerAgentExitReason"
                    | "markedMerging"
                    | "readyForReview"
            )
        });
        if viewer.is_string() && row["author"] == viewer {
            row["viewerIsAuthor"] = true.into();
        }
    }
    Ok(prs)
}

pub(crate) fn pull_request(q: &Value) -> Result<Value> {
    use sha2::{Digest, Sha256};
    let (repo, number) = q["key"]
        .as_str()
        .and_then(reference)
        .ok_or("Invalid PR link")?;
    let path = format!("/api/pr/{repo}/{number}");
    let port = port()?;
    let mut http = Easy::new();
    let change = q
        .get("approved")
        .map(|v| v.as_bool().ok_or("Expected approval state"))
        .transpose()?;
    let query = if change == Some(true) {
        "?view=0&fresh=1"
    } else {
        "?view=0"
    };
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Detail {
        number: u64,
        title: String,
        body: Option<String>,
        state: String,
        head_ref_oid: Option<String>,
        approved_for_safe_merge: bool,
        author: Option<Author>,
        base_ref_name: Option<String>,
        head_ref_name: Option<String>,
        updated_at: Option<String>,
        additions: Option<u64>,
        deletions: Option<u64>,
        changed_files: Option<u64>,
        commit_count: Option<Count>,
        is_draft: Option<bool>,
        #[serde(default)]
        reviewer_scores: HashMap<String, Score>,
        last_commit: Option<LastCommit>,
    }
    #[derive(Deserialize)]
    struct Author {
        login: String,
    }
    #[derive(Deserialize)]
    struct Count {
        #[serde(rename = "totalCount")]
        total: u64,
    }
    #[derive(Deserialize)]
    struct Score {
        score: Option<f64>,
        stale: bool,
    }
    #[derive(Deserialize)]
    struct LastCommit {
        nodes: Vec<CommitNode>,
    }
    #[derive(Deserialize)]
    struct CommitNode {
        commit: Commit,
    }
    #[derive(Deserialize)]
    struct Commit {
        #[serde(rename = "statusCheckRollup")]
        checks: Option<Checks>,
    }
    #[derive(Deserialize)]
    struct Checks {
        state: Option<String>,
    }
    let data = request(&mut http, port, &format!("{path}{query}"), None)?;
    let detail: Detail = serde_json::from_slice(&data)?;
    if detail.number != number {
        return Err("Cockpit returned a different PR".into());
    }
    let enabled = serde_json::from_slice::<Value>(&request(
        &mut http,
        port,
        "/api/settings",
        None,
    )?)?["safe_merge_approval_enabled"]
        == true;
    let body = detail.body.unwrap_or_default();
    let revision = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(
            repo,
            number,
            &detail.head_ref_oid,
            &detail.title,
            &body
        ))?)
    );
    let can_approve = enabled && detail.state == "OPEN" && detail.head_ref_oid.is_some();
    let mut approved = detail.approved_for_safe_merge;
    if let Some(next) = change {
        if next && (!can_approve || q["revision"] != revision) {
            return Err(
                "The PR changed or approval is unavailable. Refresh before approving.".into(),
            );
        }
        let payload = serde_json::to_vec(&json!({"approved":next}))?;
        let result = request(
            &mut http,
            port,
            &format!("{path}/merge-approval"),
            Some(&payload),
        )?;
        if serde_json::from_slice::<Value>(&result)?["approvedForSafeMerge"] != next {
            return Err("Approval not confirmed. Refresh to check the current state.".into());
        }
        approved = next;
    }
    let ci = detail
        .last_commit
        .and_then(|c| c.nodes.into_iter().next()?.commit.checks?.state);
    let score = detail
        .reviewer_scores
        .values()
        .filter_map(|s| s.score)
        .reduce(f64::min);
    let stale = detail
        .reviewer_scores
        .values()
        .any(|s| s.stale && s.score == score);
    Ok(
        json!({"title":detail.title,"body":body,"state":detail.state,"revision":revision,
        "author":detail.author.map(|a|a.login),"baseRef":detail.base_ref_name,"headRef":detail.head_ref_name,
        "updatedAt":detail.updated_at,"additions":detail.additions,"deletions":detail.deletions,
        "changedFiles":detail.changed_files,"commits":detail.commit_count.map(|c|c.total),
        "ciStatus":ci,"isDraft":detail.is_draft,"reviewScore":score,"reviewScoreStale":stale,
        "canApprove":can_approve,"approved":approved}),
    )
}

fn observe(c: &mut Connection, key: &str, record: &Value) -> Result<()> {
    let Some(state) = record["state"].as_str().filter(|s| known(s)) else {
        return Ok(());
    };
    if !c
        .prepare_cached("SELECT 1 FROM cockpit_listeners WHERE key=? AND state IS NOT ?")?
        .exists((key, state))?
    {
        return Ok(());
    }
    // Recheck the pane and stop marker under the same writer lock as the notice and cursor.
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut sent = false;
    if matches!(state, "closed" | "merged") {
        let mut targets = tx.prepare(&format!(
            "SELECT agent FROM cockpit_listeners
            WHERE key=? AND state<>? AND agent IN ({LIVE})"
        ))?;
        let mut body = format!("{key} has been {state}");
        if let Some(title) = record["title"].as_str().filter(|s| !s.is_empty()) {
            body.push_str(": ");
            body.extend(title.chars().take(512).filter(|ch| !ch.is_control()));
        }
        for agent in targets.query_map((key, state), |r| r.get::<_, String>(0))? {
            enqueue(
                &tx,
                &agent?,
                &body,
                "queue",
                &format!("cockpit:{}", id()),
                Some("cockpit"),
            )?;
            sent = true;
        }
    }
    tx.execute(
        "UPDATE cockpit_listeners SET state=?2 WHERE key=?1 AND state IS NOT ?2",
        (key, state),
    )?;
    tx.commit()?;
    if sent {
        daemon::dispatch();
    }
    Ok(())
}

fn subscriptions(c: &Connection) -> Result<Vec<(String, bool)>> {
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!("SELECT p.key, NOT p.registered AND p.retry_at<=?
        FROM cockpit_pr p WHERE EXISTS(SELECT 1 FROM cockpit_listeners l WHERE l.key=p.key AND l.agent IN ({LIVE}))")
    });
    Ok(c.prepare_cached(&SQL)?
        .query_map([now()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn watch(mut keys: Vec<(String, bool)>) -> Result<()> {
    let port = port()?;
    let mut http = Easy::new();
    let mut c = crate::db()?;
    while !keys.is_empty() {
        let mut registrations = 8;
        for batch in keys.chunks(100) {
            let mut refs = String::new();
            for (key, _) in batch {
                if !refs.is_empty() {
                    refs.push(',');
                }
                refs.push_str(key);
            }
            let path = format!("/api/pr-states?keys={}", http.url_encode(refs.as_bytes()));
            let Ok(bytes) = request(&mut http, port, &path, None) else {
                break;
            };
            let Ok(response) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            let Some(states) = response["states"].as_object() else {
                continue;
            };
            for (key, pending) in batch {
                if let Some(record) = states.get(key) {
                    observe(&mut c, key, record)?;
                }
                if *pending
                    && registrations > 0
                    && let Some((repo, number)) = reference(key)
                {
                    let body = serde_json::to_vec(&json!({"repo":repo,"number":number}))?;
                    let ok = request(&mut http, port, "/register", Some(&body)).is_ok();
                    c.execute("UPDATE cockpit_pr SET registered=?,retry_at=? WHERE key=? AND NOT registered",
                        (ok, now() + 60_000, key))?;
                    registrations = if ok { registrations - 1 } else { 0 };
                }
            }
        }
        thread::sleep(Duration::from_secs(3));
        keys = subscriptions(&c)?;
    }
    Ok(())
}

pub fn start() {
    if let Err(e) = crate::db().and_then(|c| moved(&c)) {
        eprintln!("Restoring Cockpit subscriptions: {e}");
    }
}

pub fn tick(c: &Connection) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.load(Ordering::Acquire) {
        return;
    }
    let keys = match subscriptions(c) {
        Ok(keys) if keys.is_empty() => return,
        Ok(keys) => keys,
        Err(e) => {
            eprintln!("Loading Cockpit subscriptions: {e}");
            return;
        }
    };
    RUNNING.store(true, Ordering::Release);
    if let Err(e) = thread::Builder::new()
        .name("cockpit".into())
        .spawn(move || {
            if let Err(e) = watch(keys) {
                eprintln!("Watching Cockpit subscriptions: {e}");
            }
            RUNNING.store(false, Ordering::Release);
        })
    {
        RUNNING.store(false, Ordering::Release);
        eprintln!("Starting Cockpit worker: {e}");
    }
}

#[test]
fn session_prs_include_unopened_sessions_once_and_skip_killed_agents() {
    let c = Connection::open_in_memory().unwrap();
    crate::init_schema(&c).unwrap();
    for (id, updated) in [("old", 1), ("new", 2), ("gone", 3)] {
        c.execute("INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES(?1,?1,'/','','',0,?2)",(id,updated)).unwrap();
    }
    mention(&c, "old", "https://github.com/demo/app/pull/42").unwrap();
    listen(&c, "new", "pr-cockpit listen Demo/app#42").unwrap();
    mention(&c, "gone", "pr://demo/app/99").unwrap();
    c.execute("UPDATE agents SET state='killed' WHERE id='gone'", [])
        .unwrap();
    assert_eq!(
        session_prs(&c, None).unwrap(),
        json!([{"key":"Demo/app#42","title":"new","agent":"new"}])
    );
    assert_eq!(
        session_prs(&c, Some("old")).unwrap(),
        json!([{"key":"demo/app#42","title":"old","agent":"old"}])
    );
}
