use super::{Method, port, reference, request};
use crate::Result;
use curl::easy::Easy;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

struct Snapshot<'a> {
    repo: &'a str,
    number: u64,
    detail: Value,
    can_approve: bool,
    stack: Result<Value, String>,
    draft: Result<Value, String>,
    mutations: Value,
}

fn get(http: &mut Easy, port: u16, path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&request(
        http,
        port,
        path,
        Method::Get,
    )?)?)
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

fn nodes(list: &Value) -> impl Iterator<Item = &Value> {
    items(&list["nodes"])
}

fn snapshot<'a>(http: &mut Easy, port: u16, key: &'a str, fresh: bool) -> Result<Snapshot<'a>> {
    let (repo, number) = reference(key).ok_or("Invalid PR link")?;
    let path = format!("/api/pr/{repo}/{number}");
    // Read writes first: Cockpit drops one only after its cached detail reflects it.
    let mutations = get(
        http,
        port,
        &format!("/api/mutations?repo={repo}&number={number}"),
    )?["mutations"]
        .take();
    let query = if fresh { "?view=0&fresh=1" } else { "?view=0" };
    let detail = get(http, port, &format!("{path}{query}"))?;
    if detail["number"] != number {
        return Err("Cockpit returned a different PR".into());
    }
    let open = detail["state"] == "OPEN";
    let part = |http: &mut Easy, enabled: bool, resource: &str, field: &str| {
        if !enabled {
            return Ok(Value::Null);
        }
        get(http, port, &format!("{path}/{resource}"))
            .map(|mut reply| reply[field].take())
            .map_err(|e| e.to_string())
    };
    let draft = part(http, open, "pending-review", "review");
    let settings = get(http, port, "/api/settings")?;
    let stacks = open && settings["github_stacks_enabled"] == true;
    let can_approve = open
        && settings["safe_merge_approval_enabled"] == true
        && detail["headRefOid"].is_string()
        && viewer_is_author(&detail);
    let stack = part(http, stacks, "stack", "stack");
    Ok(Snapshot {
        repo,
        number,
        detail,
        can_approve,
        stack,
        draft,
        mutations,
    })
}

fn viewer_is_author(detail: &Value) -> bool {
    detail["viewerLogin"].is_string() && detail["author"]["login"] == detail["viewerLogin"]
}

fn drafts(draft: &Value) -> usize {
    draft["comments"].as_array().map_or(0, Vec::len)
}

fn revision(s: &Snapshot) -> Result<String> {
    let d = &s.detail;
    let draft = s.draft.as_ref().ok().map(|r| (&r["id"], drafts(r)));
    let stack = s.stack.as_ref().ok().map(|k| {
        (
            &k["number"],
            &k["baseRef"],
            &k["mergeQueue"],
            &k["mergeThrough"],
        )
    });
    let seen = (
        s.repo,
        s.number,
        &d["headRefOid"],
        &d["title"],
        &d["body"],
        draft,
        stack,
    );
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&seen)?)))
}

fn stack_blocker(stack: &Value, s: &Snapshot) -> Option<String> {
    let moved = items(&stack["layers"])
        .any(|layer| layer["number"] == s.number && layer["headSha"] != s.detail["headRefOid"]);
    if moved {
        return Some("This pull request changed. Refresh before merging.".into());
    }
    Some(stack["mergeThrough"]["blocker"].as_str()?.to_owned())
}

fn view(s: &Snapshot) -> Result<Value> {
    let d = &s.detail;
    let author = d["author"]["login"].as_str();
    let mut reviewers: Vec<(&str, &str, bool)> = Vec::new();
    for review in nodes(&d["reviews"]) {
        let (Some(login), Some(state)) =
            (review["author"]["login"].as_str(), review["state"].as_str())
        else {
            continue;
        };
        if Some(login) == author {
            continue;
        }
        match reviewers.iter_mut().find(|r| r.0 == login) {
            Some(entry) if state != "COMMENTED" => entry.1 = state,
            Some(_) => (),
            None => reviewers.push((login, state, false)),
        }
    }
    for request in nodes(&d["reviewRequests"]) {
        let who = &request["requestedReviewer"];
        let team = who["login"].is_null();
        let Some(name) = who[if team { "name" } else { "login" }].as_str() else {
            continue;
        };
        reviewers.retain(|r| (r.0, r.2) != (name, team));
        reviewers.push((name, "REQUESTED", team));
    }

    let said =
        |c: &Value| json!({"author":c["author"]["login"],"at":c["createdAt"],"body":c["body"]});
    let mut timeline: Vec<Value> = nodes(&d["comments"]).map(said).collect();
    for review in nodes(&d["reviews"]) {
        if review["state"] != "COMMENTED" || review["body"].as_str().is_some_and(|b| !b.is_empty())
        {
            timeline.push(
                json!({"author":review["author"]["login"],"at":review["submittedAt"],
                "state":review["state"],"body":review["body"]}),
            );
        }
    }
    for thread in nodes(&d["reviewThreads"]) {
        let comments: Vec<Value> = nodes(&thread["comments"]).map(said).collect();
        if let Some(first) = comments.first() {
            timeline.push(json!({"at":first["at"],"path":thread["path"],"line":thread["line"],
                "resolved":thread["isResolved"],"outdated":thread["isOutdated"],"comments":comments}));
        }
    }
    timeline.sort_by(|a, b| a["at"].as_str().cmp(&b["at"].as_str()));
    let earlier = timeline.len().saturating_sub(100);
    timeline.drain(..earlier);

    let scores = || d["reviewerScores"].as_object().into_iter().flatten();
    let score = scores()
        .filter_map(|(_, s)| s["score"].as_f64())
        .reduce(f64::min);
    let stale = scores().any(|(_, s)| s["stale"] == true && s["score"].as_f64() == score);
    let stack = match &s.stack {
        Ok(stack) if !stack.is_null() => {
            let layers: Vec<Value> = items(&stack["layers"])
                .map(|l| json!({"number":l["number"],"title":l["title"],"state":l["state"],"draft":l["draft"],"queued":l["queued"]}))
                .collect();
            let through: Vec<&Value> = items(&stack["mergeThrough"]["layers"])
                .map(|l| &l["number"])
                .collect();
            json!({"number":stack["number"],"baseRef":stack["baseRef"],"mergeQueue":stack["mergeQueue"],"layers":layers,
                "through":through,"method":stack["mergeThrough"]["method"],"blocker":stack_blocker(stack, s)})
        }
        _ => Value::Null,
    };
    let mutations: Vec<Value> = items(&s.mutations)
        .map(|m| json!({"id":m["id"],"kind":m["kind"],"failed":m["state"] == "failed","error":m["error"]}))
        .collect();
    Ok(
        json!({"title":d["title"],"body":d["body"].as_str().unwrap_or_default(),"state":d["state"],"revision":revision(s)?,
        "author":author,"baseRef":d["baseRefName"],"headRef":d["headRefName"],"updatedAt":d["updatedAt"],
        "additions":d["additions"],"deletions":d["deletions"],"changedFiles":d["changedFiles"],
        "commits":d["commitCount"]["totalCount"],"isDraft":d["isDraft"],
        "ciStatus":d["lastCommit"]["nodes"][0]["commit"]["statusCheckRollup"]["state"],
        "reviewScore":score,"reviewScoreStale":stale,"canApprove":s.can_approve,"approved":d["approvedForSafeMerge"] == true,
        "viewerIsAuthor":viewer_is_author(d),"viewerReview":d["viewerReviewState"],
        "reviewDecision":d["reviewDecision"],"mergeable":d["mergeable"],"mergeStateStatus":d["mergeStateStatus"],
        "mergeMethod":d["mergeMethod"],
        "reviewers":reviewers.iter().map(|(name, state, team)| json!({"name":name,"state":state,"team":team})).collect::<Vec<_>>(),
        "timeline":timeline,"earlier":earlier,
        "drafts":s.draft.as_ref().ok().map(drafts),"reviewProblem":s.draft.as_ref().err(),
        "stack":stack,"stackProblem":s.stack.as_ref().err(),"mutations":mutations}),
    )
}

pub(crate) fn pull_request(q: &Value) -> Result<Value> {
    let key = q["key"].as_str().ok_or("Invalid PR link")?;
    let port = port()?;
    let mut http = Easy::new();
    let mut s = snapshot(&mut http, port, key, q["approved"] == true)?;
    if let Some(value) = q.get("approved") {
        let approved = value.as_bool().ok_or("Expected approval state")?;
        if approved && (!s.can_approve || q["revision"] != revision(&s)?) {
            return Err(
                "The PR changed or approval is unavailable. Refresh before approving.".into(),
            );
        }
        let body = serde_json::to_vec(&json!({"approved":approved}))?;
        let path = format!("/api/pr/{}/{}/merge-approval", s.repo, s.number);
        let result = request(&mut http, port, &path, Method::Post(&body))?;
        if serde_json::from_slice::<Value>(&result)?["approvedForSafeMerge"] != approved {
            return Err("Refresh to check the current approval.".into());
        }
        s.detail["approvedForSafeMerge"] = value.clone();
    }
    view(&s)
}

pub(crate) fn act(q: &Value) -> Result<Value> {
    let key = q["key"].as_str().ok_or("Invalid PR link")?;
    let action = &q["action"];
    let kind = action["kind"].as_str().ok_or("Missing action")?;
    let judgment = matches!(kind, "review" | "merge");
    let port = port()?;
    let mut http = Easy::new();
    let s = snapshot(&mut http, port, key, judgment)?;
    let d = &s.detail;
    if judgment && q["revision"] != revision(&s)? {
        return Err("This pull request changed. Refresh before you review or merge.".into());
    }
    let text = || action["body"].as_str().ok_or("Missing text");
    let payloads = match kind {
        "review" => {
            let event = action["event"].as_str().unwrap_or_default();
            if !matches!(event, "APPROVE" | "REQUEST_CHANGES" | "COMMENT") {
                return Err("Unknown review".into());
            }
            if event != "COMMENT" && viewer_is_author(d) {
                return Err(
                    "GitHub does not accept approvals or change requests on your own pull request."
                        .into(),
                );
            }
            let mut payload = json!({"kind":"review-verdict","event":event,"body":text()?,"headSha":d["headRefOid"]});
            let draft = s.draft.as_ref().map_err(String::clone)?;
            if !draft.is_null() {
                payload["pendingReviewId"] = draft["id"].clone();
            }
            vec![payload]
        }
        "comment" => vec![json!({"kind":"comment","body":text()?})],
        "reviewers" => [
            ("remove", "unrequest-reviewers"),
            ("request", "request-reviewers"),
        ]
        .into_iter()
        .filter(|(field, _)| {
            action[*field]
                .as_array()
                .is_some_and(|logins| !logins.is_empty())
        })
        .map(|(field, kind)| json!({"kind":kind,"logins":action[field]}))
        .collect(),
        "close" | "reopen" => vec![json!({"kind":kind})],
        "merge" => match s.stack.as_ref().map_err(String::clone)? {
            Value::Null => vec![
                json!({"kind":"merge","force":false,"baseRef":d["baseRefName"],"headSha":d["headRefOid"],
                "method":d["mergeMethod"],"source":d["mergeMethodSource"]}),
            ],
            stack => {
                if let Some(blocker) = stack_blocker(stack, &s) {
                    return Err(blocker.into());
                }
                let plan = &stack["mergeThrough"];
                vec![
                    json!({"kind":"stack-merge","stack":stack["number"],"baseRef":stack["baseRef"],
                    "layers":plan["layers"],"method":plan["method"]}),
                ]
            }
        },
        "dismiss" => {
            let id = items(&s.mutations)
                .find(|m| m["id"] == action["id"] && m["state"] == "failed")
                .and_then(|m| m["id"].as_u64())
                .ok_or("Already dismissed")?;
            request(
                &mut http,
                port,
                &format!("/api/mutations/{id}"),
                Method::Delete,
            )?;
            vec![]
        }
        _ => return Err("Unknown action".into()),
    };
    let busy = |payload: &Value| {
        items(&s.mutations).any(|m| m["kind"] == payload["kind"] && m["state"] == "pending")
    };
    if payloads.iter().any(busy) {
        return Err("Cockpit is still sending your previous change.".into());
    }
    for payload in payloads {
        let body = serde_json::to_vec(&json!({"repo":s.repo,"number":s.number,"payload":payload}))?;
        request(&mut http, port, "/api/mutations", Method::Post(&body))?;
    }
    view(&snapshot(&mut http, port, key, false)?)
}

struct FileDiff<'a> {
    path: &'a str,
    status: &'static str,
    additions: usize,
    deletions: usize,
    hunks: Option<std::ops::Range<usize>>,
}

fn files(patch: &str) -> Vec<FileDiff<'_>> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut offset = 0;
    for raw in patch.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let line = raw.trim_end_matches(['\n', '\r']);
        if let Some(names) = line.strip_prefix("diff --git ") {
            files.push(FileDiff {
                path: names.rsplit_once(" b/").map_or(names, |n| n.1),
                status: "modified",
                additions: 0,
                deletions: 0,
                hunks: None,
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if let Some(hunks) = &mut file.hunks {
            hunks.end = offset;
            file.additions += usize::from(line.starts_with('+'));
            file.deletions += usize::from(line.starts_with('-'));
        } else if line.starts_with("@@") {
            file.hunks = Some(start..offset);
        } else if line.starts_with("new file mode") {
            file.status = "added";
        } else if line.starts_with("deleted file mode") {
            file.status = "deleted";
        } else if let Some(path) = line.strip_prefix("rename to ") {
            (file.path, file.status) = (path, "renamed");
        } else if let Some(path) = line.strip_prefix("+++ b/") {
            file.path = path;
        }
    }
    files
}

pub(crate) fn diff(q: &Value) -> Result<Value> {
    const LIMIT: usize = 256 * 1024;
    let (repo, number) = q["key"]
        .as_str()
        .and_then(reference)
        .ok_or("Invalid PR link")?;
    let bytes = request(
        &mut Easy::new(),
        port()?,
        &format!("/api/pr/{repo}/{number}/diff"),
        Method::Get,
    )?;
    let patch = String::from_utf8_lossy(&bytes);
    let files = files(&patch);
    let Some(path) = q["path"].as_str() else {
        return Ok(
            json!({"files":files.iter().map(|f| json!({"path":f.path,"status":f.status,
            "additions":f.additions,"deletions":f.deletions})).collect::<Vec<_>>()}),
        );
    };
    let file = files
        .iter()
        .find(|f| f.path == path)
        .ok_or("This file is no longer in the diff. Refresh the file list.")?;
    let hunks = file.hunks.clone().map_or("", |range| &patch[range]);
    let end = match hunks.as_bytes().get(..LIMIT) {
        Some(head) => head.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1),
        None => hunks.len(),
    };
    Ok(json!({"patch":hunks[..end],"truncated":end < hunks.len()}))
}

pub(crate) fn people(q: &Value) -> Result<Value> {
    let (repo, _) = q["key"]
        .as_str()
        .and_then(reference)
        .ok_or("Invalid PR link")?;
    let users = get(
        &mut Easy::new(),
        port()?,
        &format!("/api/repo-users?repo={repo}"),
    )?;
    Ok(items(&users)
        .filter_map(|user| user["login"].as_str())
        .collect())
}
