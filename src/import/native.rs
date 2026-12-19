use super::*;
use std::{collections::BTreeSet, io::BufReader};

fn files(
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

pub(super) fn journals(
    store: &mut Store,
    source: &str,
    home: &Path,
    path: Option<&Path>,
    explicit: bool,
) -> BTreeSet<PathBuf> {
    let mut paths = files(source, home, path, explicit, &mut store.report);
    if path.is_none() {
        for handle in store.meta.keys().filter_map(|key| {
            let (provider, handle) = key.split_once(':')?;
            (provider == source).then_some(Path::new(handle))
        }) {
            if handle.is_absolute()
                && handle.extension().is_some_and(|x| x == "jsonl")
                && !paths.contains(handle)
                && handle.is_file()
            {
                paths.insert(handle.to_owned());
            }
        }
    }
    paths
}

pub(super) fn run(
    store: &mut Store,
    source: &'static str,
    home: &Path,
    path: Option<&Path>,
    explicit: bool,
) -> Result<()> {
    let mut files = journals(store, source, home, path, explicit);
    if store.paseo_only {
        files.retain(|path| {
            identity(source, path).is_ok_and(|(id, _)| store.owner(source, &id, path).is_some())
        });
    }
    import(store, source, files, explicit)
}

pub(super) fn import(
    store: &mut Store,
    source: &'static str,
    files: BTreeSet<PathBuf>,
    explicit: bool,
) -> Result<()> {
    let total = files.len();
    if explicit && total == 0 {
        store.report.error(source, "No session journals found");
    }
    for (n, file) in files.into_iter().enumerate() {
        store.progress(source, n + 1, total)?;
        let key = format!("{source}:{}", file.display());
        let result = (|| -> Result<()> {
            let signature = stamp(&file)?;
            let version = format!("usage2:{signature}");
            if !store.unchanged(&key, &version)? {
                store.parse(file.metadata()?.len() >= 4 << 20, |s| {
                    journal(s, source, &file)
                })?;
                if stamp(&file)? != signature {
                    return Err("Journal changed during import; rescan to sync".into());
                }
                remember(&store.db, &key, &version)?;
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
        if let Some(id) = external_id(source, path, &v) {
            let header = if source == "codex" {
                v["payload"].take()
            } else {
                v
            };
            return Ok((id, header));
        }
    }
    Err(format!("Missing {source} session metadata").into())
}

pub(super) fn external_id(source: &str, path: &Path, v: &Value) -> Option<String> {
    if source == "codex" {
        if v["type"] != "session_meta" {
            return None;
        }
        let meta = &v["payload"];
        return meta["id"]
            .as_str()
            .or_else(|| meta["session_id"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    let id = v["sessionId"].as_str().filter(|s| !s.is_empty())?;
    if v["isSidechain"] == true
        || path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|s| s == "subagents")
    {
        Some(format!("{id}:{}", path.file_stem()?.to_string_lossy()))
    } else {
        Some(id.to_owned())
    }
}

pub(super) fn parent(source: &str, external: &str, header: &Value) -> String {
    let id = if source == "claude" {
        external.split_once(':').map(|(id, _)| id)
    } else {
        header
            .pointer("/source/subagent/thread_spawn/parent_thread_id")
            .and_then(Value::as_str)
            .or_else(|| header["parent_thread_id"].as_str())
    };
    id.filter(|id| !id.is_empty())
        .map_or_else(String::new, |id| format!("{source}:{id}"))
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

fn call_body(item: &Value, name: &str) -> String {
    let input = item
        .get("arguments")
        .or_else(|| item.get("input"))
        .unwrap_or(&item["action"]);
    match input.as_str() {
        Some(s) => format!("{name} {s}"),
        None => format!("{name} {input}"),
    }
}

pub(super) fn replacement(summary: &str, history: &Value, data: &mut Value) {
    let Some(items) = history.as_array() else {
        return;
    };
    let mut body = String::new();
    let mut has_summary = false;
    for item in items {
        let (role, part) = match text(item, "type") {
            "message" => (text(item, "role"), content(&item["content"], data)),
            "function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call" => {
                let name = item["name"].as_str().unwrap_or(text(item, "type"));
                ("tool_call", call_body(item, name))
            }
            "function_call_output" | "custom_tool_call_output" => {
                ("tool", content(&item["output"], data))
            }
            "compaction_summary" => ("summary", text(item, "summary").to_owned()),
            "compaction" if item["encrypted_content"].is_string() => (
                "summary",
                "The provider's encrypted compaction is unavailable here.".to_owned(),
            ),
            _ => continue,
        };
        if !part.is_empty() {
            has_summary |= part == summary;
            body.push('[');
            body.push_str(role);
            body.push_str("]\n");
            body.push_str(&part);
            body.push('\n');
        }
    }
    if !body.is_empty() {
        if !has_summary {
            body.push_str(summary);
        }
        data["plyReplacement"] = body.into();
    }
}

fn codex_counts(u: &Value) -> Option<[u64; 4]> {
    Some([
        u["input_tokens"].as_u64()?,
        u["cached_input_tokens"].as_u64().unwrap_or_default(),
        u["output_tokens"].as_u64()?,
        u["cache_write_input_tokens"].as_u64().unwrap_or_default(),
    ])
}

pub(super) fn codex_usage(info: &Value, previous: &mut Option<[u64; 4]>) -> Option<Value> {
    let total = codex_counts(&info["total_token_usage"]);
    // Rate-limit updates can repeat the last completed request.
    if total.is_some() && total == *previous {
        return None;
    }
    let prior = *previous;
    if total.is_some() {
        *previous = total;
    }
    let [input, cached, output, written] =
        codex_counts(&info["last_token_usage"]).or_else(|| {
            let mut delta = total?;
            if let Some(prior) = prior {
                for (count, before) in delta.iter_mut().zip(prior) {
                    *count = count.checked_sub(before)?;
                }
            }
            Some(delta)
        })?;
    let mut usage = json!({"input":input,"cached":cached,"output":output,"cache_write":written});
    if let Some(window) = info["model_context_window"].as_u64() {
        usage["context_window"] = window.into();
    }
    Some(usage)
}

pub(super) fn journal(store: &mut Store, source: &'static str, path: &Path) -> Result<()> {
    let (id, header) = identity(source, path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, fs::File::open(path)?);
    let tx = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let created = timestamp(&tx, &header["timestamp"])?.unwrap_or_else(|| modified(path));
    let mut session = Session::start(&tx, source, &id, text(&header, "cwd"), created)?;
    session.parent = parent(source, &id, &header);
    if source == "claude" {
        session.model = "opus".into();
    }
    let (mut buf, mut line) = (Vec::new(), 0);
    let mut messages = 0;
    let mut boundary = false;
    let mut previous = None;
    let mut codex_total = None;
    if source == "codex" {
        session.model = text(&header, "model").into();
    }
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
        if source == "codex" && typ == "event_msg" && msg["type"] == "token_count" {
            if let Some(usage) = codex_usage(&msg["info"], &mut codex_total) {
                let data = json!({"model":session.model,"usage":usage});
                session.event(&tx, &key, "import_usage", "", &data, time)?;
            }
            continue;
        }
        let mut data = json!({"source":source});
        for field in [
            "uuid",
            "parentUuid",
            "requestId",
            "isSidechain",
            "isCompactSummary",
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
                let summary = text(msg, "message");
                replacement(summary, &msg["replacement_history"], &mut data);
                session.event(&tx, &key, "compaction", summary, &data, time)?;
                continue;
            }
            if typ != "response_item" {
                continue;
            }
            data["toolCallId"] = msg["call_id"].clone();
            match text(msg, "type") {
                "function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call" => {
                    let name = msg["name"].as_str().unwrap_or(text(msg, "type"));
                    data["toolName"] = name.into();
                    let body = call_body(msg, name);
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
        } else {
            let reset = typ == "system" && v["subtype"] == "compact_boundary";
            if reset || (v["isCompactSummary"] == true && !boundary) {
                if let Some((line, part)) = previous {
                    let after = match part {
                        Some(i) => format!("claude:{line}:{i}"),
                        None => format!("claude:{line}"),
                    };
                    session.event(
                        &tx,
                        &format!("{key}:boundary"),
                        "reset_boundary",
                        "",
                        &json!({"source":source,"plyAfter":after,"compactMetadata":v["compactMetadata"]}),
                        time,
                    )?;
                }
                boundary = true;
            }
            if !matches!(typ, "user" | "assistant") {
                continue;
            }
            boundary = false;
        }
        let role = msg["role"].as_str().unwrap_or(typ);
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let body = content(&msg["content"], &mut data);
        if !body.is_empty() || data["attachments"].is_array() {
            session.event(&tx, &key, role, &body, &data, time)?;
            previous = Some((line, None));
            messages += 1;
        } else if source == "claude" && role == "assistant" && data["usage"].is_object() {
            session.event(
                &tx,
                &format!("{key}:usage"),
                "import_usage",
                "",
                &data,
                time,
            )?;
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
                    previous = Some((line, Some(i)));
                }
                "tool_result" => {
                    let mut result =
                        json!({"toolCallId":part["tool_use_id"],"isError":part["is_error"]});
                    let body = content(&part["content"], &mut result);
                    session.event(&tx, &sub, "tool", &body, &result, time)?;
                    previous = Some((line, Some(i)));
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
