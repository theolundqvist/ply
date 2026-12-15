use super::*;
use std::{collections::BTreeSet, io::BufReader};

pub(super) fn files(
    source: &str,
    home: &Path,
    path: Option<&Path>,
    explicit: bool,
    report: &mut Report,
) -> BTreeSet<PathBuf> {
    let (env_key, dirs): (_, &[_]) = match source {
        "claude" => ("CLAUDE_CONFIG_DIR", &["projects"]),
        _ => ("CODEX_HOME", &["sessions", "archived_sessions"]),
    };
    let mut files = BTreeSet::new();
    let mut roots = vec![];
    if let Some(p) = path {
        if explicit && p.is_file() {
            files.insert(p.into());
            return files;
        }
        roots.extend([p.join(format!(".{source}")), p.join(source)]);
        if explicit {
            roots.push(p.into());
        }
    } else {
        roots.push(home.join(format!(".{source}")));
        if let Some(p) = env::var_os(env_key) {
            roots.push(p.into());
        }
    }
    let mut collect = |p: &Path, _: &mut Report| {
        if p.extension().is_some_and(|s| s == "jsonl") {
            files.insert(p.into());
        }
    };
    for root in &roots {
        for dir in dirs {
            let p = root.join(dir);
            if p.is_dir() {
                walk(&p, report, &mut collect);
            }
        }
    }
    if explicit
        && let Some(p) = path
        && p.is_dir()
        && !roots
            .iter()
            .any(|r| dirs.iter().any(|d| r.join(d).is_dir()))
    {
        walk(p, report, &mut collect);
    }
    files
}

pub(super) fn run(
    store: &mut Store,
    source: &'static str,
    home: &Path,
    path: Option<&Path>,
    explicit: bool,
) -> Result<()> {
    let files = files(source, home, path, explicit, &mut store.report);
    let total = files.len();
    if explicit && total == 0 {
        store.report.error(source, "No session journals found");
    }
    for (n, file) in files.into_iter().enumerate() {
        store.progress(source, n + 1, total)?;
        let key = format!("{source}:{}", file.display());
        let result = (|| -> Result<()> {
            let signature = stamp(&file)?;
            if !store.unchanged(&key, &signature)? {
                store.parse(file.metadata()?.len() >= 4 << 20, |s| {
                    journal(s, source, &file)
                })?;
                if stamp(&file)? != signature {
                    return Err("Journal changed during import; rescan to sync".into());
                }
                remember(&store.db, &key, &signature)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            if e.is::<rusqlite::Error>() {
                return Err(e);
            }
            store.report.error(file.display(), e);
        }
    }
    Ok(())
}

pub(super) fn identity(source: &str, path: &Path) -> Result<(String, Value)> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    let (mut buf, mut line) = (Vec::new(), 0);
    while let Some(mut v) = omp::next(&mut reader, &mut buf, &mut line)? {
        if source == "codex" {
            if v["type"] != "session_meta" {
                continue;
            }
            let meta = v["payload"].take();
            let id = meta["id"]
                .as_str()
                .or_else(|| meta["session_id"].as_str())
                .ok_or("Missing Codex session ID")?;
            if !id.is_empty() {
                return Ok((id.into(), meta));
            }
        } else if let Some(id) = v["sessionId"].as_str().filter(|s| !s.is_empty()) {
            let external = if path
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|s| s == "subagents")
            {
                format!("{id}:{}", path.file_stem().unwrap().to_string_lossy())
            } else {
                id.to_owned()
            };
            return Ok((external, v));
        }
    }
    Err(format!("Missing {source} session metadata").into())
}

fn content(value: &Value, data: &mut Value) -> String {
    let mut body = String::new();
    omp::append_content(&mut body, value);
    for item in value.as_array().into_iter().flatten() {
        let image = match text(item, "type") {
            "image" if item["source"]["type"] == "base64" => {
                json!({"mime":item["source"]["media_type"],"data":item["source"]["data"]})
            }
            "input_image" | "output_image" => {
                let Some((mime, bytes)) = text(item, "image_url")
                    .strip_prefix("data:")
                    .and_then(|s| s.split_once(";base64,"))
                else {
                    body.push_str(text(item, "image_url"));
                    continue;
                };
                json!({"mime":mime,"data":bytes})
            }
            _ => continue,
        };
        if data["attachments"].is_null() {
            data["attachments"] = json!([]);
        }
        data["attachments"].as_array_mut().unwrap().push(image);
    }
    body
}

pub(super) fn journal(store: &mut Store, source: &'static str, path: &Path) -> Result<()> {
    let (id, header) = identity(source, path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, fs::File::open(path)?);
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let created = timestamp(&tx, &header["timestamp"])?.unwrap_or_else(|| modified(path));
    let mut session = Session::start(&tx, source, &id, text(&header, "cwd"), created)?;
    if source == "claude" {
        session.model = "opus".into();
        if let Some((parent, _)) = id.split_once(':') {
            session.parent = format!("claude:{parent}");
        }
    } else if let Some(parent) = header
        .pointer("/source/subagent/thread_spawn/parent_thread_id")
        .and_then(Value::as_str)
    {
        session.parent = format!("codex:{parent}");
    }
    let (mut buf, mut line) = (Vec::new(), 0);
    let mut messages = 0;
    while let Some(v) = omp::next(&mut reader, &mut buf, &mut line)? {
        let time = timestamp(&tx, &v["timestamp"])?.unwrap_or(session.updated);
        session.updated = session.updated.max(time);
        let key = format!("i:{}:{source}:{line}", session.id);
        let typ = text(&v, "type");
        let msg = if source == "codex" {
            &v["payload"]
        } else {
            &v["message"]
        };
        if let Some(cwd) = v["cwd"]
            .as_str()
            .or_else(|| msg["cwd"].as_str())
            .filter(|s| !s.is_empty())
        {
            session.cwd = cwd.into();
        }
        if let Some(model) = msg["model"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != "<synthetic>")
        {
            session.model = model.into();
        }
        if let Some(level) = msg["effort"].as_str().or_else(|| v["effort"].as_str()) {
            session.effort = level.into();
        }
        if let Some(name) = v["customTitle"]
            .as_str()
            .or_else(|| v["agentName"].as_str())
            .or_else(|| msg["thread_name"].as_str())
        {
            session.title = name.into();
        }
        let mut data = json!({"source":source});
        for field in [
            "uuid",
            "parentUuid",
            "requestId",
            "isSidechain",
            "gitBranch",
        ] {
            if let Some(value) = v.get(field) {
                data[field] = value.clone();
            }
        }
        for field in ["model", "usage", "stop_reason", "phase", "id"] {
            if let Some(value) = msg.get(field) {
                data[field] = value.clone();
            }
        }
        if source == "codex" {
            if typ == "compacted" {
                session.event(&tx, &key, "compaction", text(msg, "message"), &data, time)?;
                continue;
            }
            if typ != "response_item" {
                continue;
            }
            data["toolCallId"] = msg["call_id"].clone();
            match text(msg, "type") {
                "function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call" => {
                    let name = msg["name"].as_str().unwrap_or(text(msg, "type"));
                    let input = msg
                        .get("arguments")
                        .or_else(|| msg.get("input"))
                        .unwrap_or(&msg["action"]);
                    data["toolName"] = name.into();
                    let body = match input.as_str() {
                        Some(s) => format!("{name} {s}"),
                        None => format!("{name} {input}"),
                    };
                    session.event(&tx, &key, "tool_call", &body, &data, time)?;
                    continue;
                }
                "function_call_output" | "custom_tool_call_output" => {
                    let mut body = content(&msg["output"], &mut data);
                    if body.is_empty() && !msg["output"].is_string() {
                        body = msg["output"].to_string();
                    }
                    session.event(&tx, &key, "tool", &body, &data, time)?;
                    continue;
                }
                "message" => (),
                _ => continue,
            }
        } else if !matches!(typ, "user" | "assistant") {
            continue;
        }
        let role = msg["role"].as_str().unwrap_or(typ);
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let body = content(&msg["content"], &mut data);
        if !body.is_empty() || data["attachments"].is_array() {
            session.event(&tx, &key, role, &body, &data, time)?;
            messages += 1;
        }
        for (i, part) in msg["content"].as_array().into_iter().flatten().enumerate() {
            let sub = format!("{key}:{i}");
            match text(part, "type") {
                "tool_use" | "server_tool_use" => {
                    let name = text(part, "name");
                    let call = json!({"toolName":name,"toolCallId":part["id"]});
                    session.event(
                        &tx,
                        &sub,
                        "tool_call",
                        &format!("{name} {}", part["input"]),
                        &call,
                        time,
                    )?;
                }
                "tool_result" => {
                    let mut result =
                        json!({"toolCallId":part["tool_use_id"],"isError":part["is_error"]});
                    let body = content(&part["content"], &mut result);
                    session.event(&tx, &sub, "tool", &body, &result, time)?;
                }
                _ => (),
            }
        }
    }
    if messages == 0 {
        return Err("No user or assistant messages found".into());
    }
    let count = session.finish(&tx, &path.to_string_lossy())?;
    tx.commit()?;
    store.report.events += count;
    store.report.sessions += 1;
    Ok(())
}
