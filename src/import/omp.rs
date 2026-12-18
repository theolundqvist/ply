use super::*;
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read},
    path::Component,
};

pub(super) fn supported(p: &Path) -> bool {
    if p.file_name().is_some_and(|x| x == "changes.jsonl") {
        return false;
    }
    let name = p.to_string_lossy();
    [
        ".jsonl",
        ".tar.zst",
        ".tar.gz",
        ".tgz",
        ".tar",
        ".jsonl.zst",
        ".jsonl.gz",
    ]
    .iter()
    .any(|x| name.ends_with(x))
        && !p.ancestors().skip(1).any(|dir| {
            matches!(
                dir.file_name().and_then(|n| n.to_str()),
                Some(
                    "local" | "btw-history" | "annotation-drafts" | "blobs" | "mcp" | "url-search"
                )
            )
        })
}
fn collect(path: &Path, report: &mut Report, files: &mut BTreeSet<PathBuf>) {
    if path.is_file() {
        if supported(Path::new(path.file_name().unwrap())) {
            files.insert(path.to_owned());
        }
        return;
    }
    if path.exists() {
        walk(path, report, &mut |p, _| {
            if supported(p.strip_prefix(path).unwrap()) && !p.metadata().is_ok_and(|m| m.len() == 0)
            {
                files.insert(p.to_owned());
            }
        });
    }
}
fn sibling(root: &Path, ext: &str) -> PathBuf {
    let mut name = root.as_os_str().to_owned();
    name.push(ext);
    name.into()
}
fn defaults(
    home: &Path,
    paseo: &Path,
    report: &mut Report,
    files: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    let xdg = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("omp");
    let mut bases = vec![
        xdg.clone(),
        home.join(".omp/agent"),
        home.join(".local/share/omp"),
    ];
    for key in ["PI_CODING_AGENT_DIR", "OMP_AGENT_DIR"] {
        if let Some(v) = env::var_os(key) {
            bases.push(v.into());
        }
    }
    for profiles in [xdg.join("profiles"), home.join(".omp/profiles")] {
        if profiles.exists() {
            let entries = match fs::read_dir(&profiles) {
                Ok(entries) => entries,
                Err(e) => {
                    report.error(profiles.display(), e);
                    continue;
                }
            };
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let p = entry.path();
                        bases.push(p.join("agent"));
                        bases.push(p);
                    }
                    Err(e) => report.error(profiles.display(), e),
                }
            }
        }
    }
    bases.sort();
    bases.dedup();
    for root in bases {
        collect(&root.join("sessions"), report, files);
        let pointers = root.join("custom-session-files");
        if pointers.exists() {
            walk(&pointers, report, &mut |p, r| match fs::read_to_string(p) {
                Ok(s) => {
                    let path = Path::new(s.trim());
                    if path.is_absolute() && path.extension().is_some_and(|x| x == "jsonl") {
                        let base = path.with_extension("");
                        collect(path, r, files);
                        collect(&sibling(&base, ".tar.zst"), r, files);
                        collect(&base, r, files);
                    }
                }
                Err(e) => r.error(p.display(), e),
            });
        }
    }
    collect(&paseo.join("omp-import"), report, files);
    Ok(())
}

pub(super) fn files(
    store: &mut Store,
    home: &Path,
    paseo: &Path,
    root: Option<&Path>,
) -> Result<BTreeSet<PathBuf>> {
    let mut files = BTreeSet::new();
    if let Some(p) = root {
        let roots = [
            p.join("omp"),
            p.join("sessions"),
            p.join(".local/share/omp/sessions"),
            p.join(".omp/agent/sessions"),
            p.join(".paseo/omp-import"),
        ];
        if roots.iter().any(|p| p.exists()) {
            for child in roots {
                collect(&child, &mut store.report, &mut files);
            }
        } else if !p.join("conversations").is_dir()
            && !p.join(".claude").exists()
            && !p.join(".codex").exists()
        {
            collect(p, &mut store.report, &mut files);
        }
    } else {
        defaults(home, paseo, &mut store.report, &mut files)?;
        for handle in store.meta.keys().filter_map(|x| x.strip_prefix("omp:/")) {
            let p = Path::new("/").join(handle);
            if !files.contains(&p) && p.is_file() && supported(Path::new(p.file_name().unwrap())) {
                if p.extension().is_some_and(|ext| ext == "jsonl") {
                    collect(&p.with_extension(""), &mut store.report, &mut files);
                }
                files.insert(p);
            }
        }
    }
    Ok(files)
}

pub(super) fn run(store: &mut Store, home: &Path, paseo: &Path, root: Option<&Path>) -> Result<()> {
    let files = files(store, home, paseo, root)?;
    if files.is_empty() && !store.paseo_only {
        store
            .report
            .error(root.unwrap_or(home).display(), "no OMP session files found");
        return Ok(());
    }
    let mut api = None;
    let total = files.len();
    for (n, file) in files.into_iter().enumerate() {
        store.progress("omp", n + 1, total)?;
        let key = file.to_string_lossy();
        let signature = match stamp(&file) {
            Ok(s) => s,
            Err(e) => {
                store.report.error(&key, e);
                continue;
            }
        };
        let version = format!("usage2:{signature}");
        if store.unchanged(&key, &version)? {
            continue;
        }
        let before = store.report.errors.len();
        let sessions = store.report.sessions;
        let loose = file.extension().is_some_and(|x| x == "jsonl");
        let result = if loose {
            fs::File::open(&file).map_err(Into::into).and_then(|f| {
                store.parse(f.metadata()?.len() >= 4 << 20, |s| {
                    journal(s, &file, false, modified(&file), f)
                })
            })
        } else {
            let api = api.get_or_insert_with(archive::Api::load);
            match api {
                Ok(api) => bundle(store, api, &file),
                Err(e) => Err(e.to_string().into()),
            }
        };
        if let Err(e) = result {
            if e.is::<rusqlite::Error>() {
                return Err(e);
            }
            store.report.error(&key, e);
        } else if before == store.report.errors.len()
            && (!store.paseo_only || (loose && store.report.sessions > sessions))
        {
            if stamp(&file).ok().as_ref() == Some(&signature) {
                remember(&store.db, &key, &version)?;
            } else {
                store
                    .report
                    .error(&key, "Journal changed during import; rescan to sync");
            }
        }
    }
    Ok(())
}
pub(super) fn member_path(file: &Path, member: &Path, raw: bool) -> Result<Option<PathBuf>> {
    if raw {
        return Ok(Some(file.with_extension("")));
    }
    if member.extension().is_none_or(|x| x != "jsonl") || !supported(member) {
        return Ok(None);
    }
    if member
        .components()
        .any(|c| !matches!(c, Component::CurDir | Component::Normal(_)))
    {
        return Err(format!("invalid member path {}", member.display()).into());
    }
    Ok(Some(
        file.parent()
            .unwrap()
            .join(member.strip_prefix(".").unwrap_or(member)),
    ))
}
pub(super) fn raw_archive(file: &Path) -> bool {
    file.with_extension("")
        .extension()
        .is_some_and(|x| x == "jsonl")
}

fn bundle(store: &mut Store, api: &archive::Api, file: &Path) -> Result<()> {
    let raw = raw_archive(file);
    let mut archive = api.open(file, raw)?;
    let mut found = false;
    let mtime = modified(file);
    let large = file.metadata()?.len() >= 1 << 20;
    while let Some(member) = archive.next()? {
        let path = match member_path(file, &member, raw) {
            Ok(Some(path)) => path,
            Ok(None) => continue,
            Err(e) => {
                store.report.error(file.display(), e);
                continue;
            }
        };
        found = true;
        let nested = !raw && path.parent() != file.parent();
        if let Err(e) = store.parse(large, |s| journal(s, &path, nested, mtime, &mut archive)) {
            if e.is::<rusqlite::Error>() {
                return Err(e);
            }
            store
                .report
                .error(format!("{}:{}", file.display(), member.display()), e);
        }
    }
    if !found {
        return Err("archive contains no JSONL sessions".into());
    }
    Ok(())
}
pub(super) fn record<T: serde::de::DeserializeOwned>(buf: &mut [u8]) -> serde_json::Result<T> {
    let result = serde_json::from_slice(buf);
    if result.is_ok() || !buf.windows(2).any(|s| s == b"\\u") {
        return result;
    }
    // JavaScript can persist isolated UTF-16 halves when truncating a message.
    let unit = |s: &[u8]| {
        let digits = s.strip_prefix(b"\\u")?.get(..4)?;
        u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
    };
    let mut i = 0;
    let mut changed = false;
    while i < buf.len() {
        if buf[i] != b'\\' {
            i += 1;
            continue;
        }
        let Some(code) = unit(&buf[i..]) else {
            i += 2;
            continue;
        };
        if (0xd800..=0xdbff).contains(&code) && matches!(unit(&buf[i + 6..]), Some(0xdc00..=0xdfff))
        {
            i += 12;
            continue;
        }
        if (0xd800..=0xdfff).contains(&code) {
            buf[i..i + 6].copy_from_slice(b"\\ufffd");
            changed = true;
        }
        i += 6;
    }
    if changed {
        serde_json::from_slice(buf)
    } else {
        result
    }
}

pub(super) fn next(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    n: &mut usize,
) -> Result<Option<Value>> {
    loop {
        buf.clear();
        if reader.read_until(b'\n', buf)? == 0 {
            return Ok(None);
        }
        *n += 1;
        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if *n > 1 && buf.iter().all(|&b| b == 0) {
            return Ok(None);
        }
        return record(buf)
            .map(Some)
            .map_err(|e| format!("line {n}: {e}").into());
    }
}

pub(super) fn header(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    line: &mut usize,
) -> Result<(Value, String)> {
    let mut slot = String::new();
    loop {
        let v = next(reader, buf, line)?.ok_or("missing session header")?;
        match text(&v, "type") {
            "title" => slot = text(&v, "title").trim().into(),
            "session" => {
                if text(&v, "id").is_empty() {
                    return Err("session header missing id".into());
                }
                if slot.is_empty() {
                    slot = text(&v, "title").trim().into();
                }
                return Ok((v, slot));
            }
            _ => return Err(format!("line {line}: expected OMP session header").into()),
        }
    }
}

struct Node {
    id: String,
    parent: Option<String>,
    parts: usize,
    reset: bool,
    shell: bool,
    recorded: bool,
}

fn keep<'a>(tree: &'a [Node], mut parent: Option<&'a str>, target: &str, after: bool) -> &'a str {
    if target.is_empty() {
        return "";
    }
    let mut first = "";
    for node in tree.iter().rev() {
        if parent != Some(node.id.as_str()) {
            continue;
        }
        if node.reset {
            break;
        }
        if node.id == target {
            return if !after && node.recorded {
                &node.id
            } else {
                first
            };
        }
        if node.recorded {
            first = &node.id;
        }
        parent = node.parent.as_deref();
    }
    ""
}

pub(super) fn parent(header: &Value, path: &Path, nested: bool) -> String {
    let Some(dir) = path.parent() else {
        return String::new();
    };
    let trigger = text(header, "forkTrigger");
    let parent = text(header, "parentSession");
    // Paseo copies record the original journal as fork provenance, not a task parent.
    let copy = dir.file_name().is_some_and(|s| s == "omp-import");
    if !parent.is_empty() && (trigger == "task" || (trigger.is_empty() && !copy)) {
        return format!("omp:{parent}");
    }
    let file = sibling(dir, ".jsonl");
    if nested || trigger == "task" || file.is_file() || sibling(dir, ".tar.zst").is_file() {
        format!("omp:{}", file.display())
    } else {
        String::new()
    }
}

pub(super) fn repeated_compaction(v: &Value, previous: &mut Option<(bool, Value)>) -> bool {
    let last = previous.take();
    if !v["usage"].is_object() {
        return false;
    }
    let auxiliary = match text(v, "type") {
        "compaction" => false,
        "model_usage" if matches!(text(v, "purpose"), "compact" | "compaction") => true,
        _ => return false,
    };
    if last.is_some_and(|(other, usage)| auxiliary != other && usage == v["usage"]) {
        return true;
    }
    *previous = Some((auxiliary, v["usage"].clone()));
    false
}

pub(super) fn journal(
    store: &mut Store,
    path: &Path,
    nested: bool,
    mtime: i64,
    source: impl Read,
) -> Result<()> {
    let mut reader = BufReader::with_capacity(64 * 1024, source);
    let mut buf = Vec::new();
    let mut line = 0;
    let (header, mut slot) = header(&mut reader, &mut buf, &mut line)?;
    let external = text(&header, "id");
    if store.paseo_only && store.owner("omp", external, path).is_none() {
        return Ok(());
    }
    let db = store
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let created = timestamp(&db, &header["timestamp"])?.unwrap_or(mtime);
    let mut session = Session::start(&db, "omp", external, text(&header, "cwd"), created)?;
    let path_key = path.to_string_lossy();
    if let Some(files) = header["previousSessionFiles"].as_array() {
        for f in files.iter().filter_map(Value::as_str) {
            session.reference(&db, &format!("omp:{f}"))?;
        }
    }
    session.parent = parent(&header, path, nested);
    let mut tree: Vec<Node> = Vec::new();
    let mut branched = false;
    let mut prev: Option<String> = None;
    let mut compact_usage = None;
    while let Some(v) = next(&mut reader, &mut buf, &mut line)? {
        let typ = text(&v, "type");
        let duplicate = repeated_compaction(&v, &mut compact_usage);
        if typ == "session" || typ.is_empty() {
            return Err(format!("line {line}: invalid session entry").into());
        }
        let id = v["id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("line{line}"));
        let parent = match v.get("parentId") {
            Some(p) => p.as_str().map(str::to_owned),
            None => prev.clone(),
        };
        if prev != parent || typ == "reset_boundary" {
            branched = true;
        }
        prev = Some(id.clone());
        let key = format!("i:{}:{id}", session.id);
        let message = &v["message"];
        let time = timestamp(&db, &message["timestamp"])?
            .or(timestamp(&db, &v["timestamp"])?)
            .unwrap_or(session.updated);
        session.updated = session.updated.max(time);
        let mut data = json!({"id":id,"parentId":parent,"type":typ});
        let mut parts = 0;
        let mut recorded = false;
        match typ {
            "message" => {
                let role = text(message, "role");
                let content = &message["content"];
                let kind = match role {
                    "user" => "user",
                    "assistant" => "assistant",
                    "toolResult" | "tool_result" | "tool" | "bashExecution" => "tool",
                    _ => "message",
                };
                data["role"] = json!(role);
                for field in [
                    "model",
                    "provider",
                    "toolName",
                    "toolCallId",
                    "isError",
                    "stopReason",
                    "usage",
                    "customType",
                ] {
                    if let Some(x) = message.get(field) {
                        data[field] = x.clone();
                    }
                }
                if kind == "assistant" && !text(message, "model").is_empty() {
                    session.model = text(message, "model").into();
                }
                let mut body = String::new();
                if role == "bashExecution" {
                    session.event(
                        &db,
                        &format!("{key}:call"),
                        "shell",
                        text(message, "command"),
                        &data,
                        time,
                    )?;
                    body.push_str(text(message, "output"));
                } else {
                    append_content(&mut body, content);
                }
                let items = content.as_array().map(Vec::as_slice).unwrap_or_default();
                for item in items.iter().filter(|x| text(x, "type") == "image") {
                    let image = text(item, "data");
                    let mime = text(item, "mimeType");
                    let attachment = if let Some(hash) = image.strip_prefix("blob:sha256:") {
                        if let Some(file) = blob(path, hash) {
                            json!({"path":file,"mime":mime})
                        } else {
                            store
                                .report
                                .error(format!("{path_key}:{line}"), "image blob not found");
                            continue;
                        }
                    } else {
                        json!({"data":image,"mime":mime})
                    };
                    if data["attachments"].is_null() {
                        data["attachments"] = json!([]);
                    }
                    data["attachments"].as_array_mut().unwrap().push(attachment);
                }
                if !body.is_empty() || kind != "assistant" || data.get("attachments").is_some() {
                    session.event(&db, &key, kind, &body, &data, time)?;
                    recorded = true;
                } else {
                    session.event(
                        &db,
                        &format!("{key}:usage"),
                        "import_usage",
                        "",
                        &data,
                        time,
                    )?;
                }
                for call in items
                    .iter()
                    .filter(|x| matches!(text(x, "type"), "toolCall" | "tool_call" | "tool_use"))
                {
                    parts += 1;
                    let name = text(call, "name");
                    let args = call
                        .get("arguments")
                        .or_else(|| call.get("input"))
                        .unwrap_or(&Value::Null);
                    let body = format!("{name} {args}");
                    let data =
                        json!({"id":id,"parentId":parent,"toolName":name,"toolCallId":call["id"]});
                    session.event(
                        &db,
                        &format!("{key}:{parts}"),
                        "tool_call",
                        &body,
                        &data,
                        time,
                    )?;
                }
            }
            "model_usage" if v["usage"].is_object() && !duplicate => {
                let compact = matches!(text(&v, "purpose"), "compact" | "compaction");
                let data = json!({"model":v["model"],"provider":v["provider"],
                    "usage":v["usage"],"auxiliary":true,"compact":compact});
                session.event(
                    &db,
                    &format!("{key}:usage"),
                    "import_usage",
                    "",
                    &data,
                    time,
                )?;
            }
            "session_init" => {
                if session.title.is_empty() {
                    session.title = title(text(&v, "task"));
                }
                if !text(&v, "resolvedModel").is_empty() {
                    session.model = text(&v, "resolvedModel").into();
                }
                data["agent"] = v["agent"].clone();
                session.event(&db, &key, typ, text(&v, "task"), &data, time)?;
            }
            "title" | "title_change" | "session_info" => {
                let name = if typ == "session_info" {
                    text(&v, "name")
                } else {
                    text(&v, "title")
                };
                if !name.is_empty() {
                    slot = name.into();
                }
            }
            "model_change" if matches!(text(&v, "role"), "" | "default") => {
                let model = [text(&v, "model"), text(&v, "modelId")]
                    .into_iter()
                    .find(|x| !x.is_empty());
                if let Some(m) = model {
                    session.model = m.into();
                }
            }
            "thinking_level_change" => session.effort = text(&v, "thinkingLevel").into(),
            "compaction" | "branch_summary" | "reset_boundary" | "label" | "custom_message" => {
                let mut body = String::new();
                if typ == "custom_message" {
                    append_content(&mut body, &v["content"]);
                } else if typ == "label" {
                    body.push_str(text(&v, "label"));
                } else {
                    body.push_str(text(&v, "summary"));
                }
                for field in ["targetId", "fromId", "firstKeptEntryId", "customType"] {
                    if let Some(x) = v.get(field) {
                        data[field] = x.clone();
                    }
                }
                if typ == "compaction" {
                    for field in ["tokensBefore", "tokensAfter", "model", "provider"] {
                        if let Some(value) = v.get(field) {
                            data[field] = value.clone();
                        }
                    }
                    if !duplicate && v["usage"].is_object() {
                        data["usage"] = v["usage"].clone();
                    }
                    if !data["firstKeptEntryId"].is_string()
                        && let Some(entry) = v["firstKeptEntryIndex"]
                            .as_u64()
                            .and_then(|i| i.checked_sub(1))
                            .and_then(|i| tree.get(i as usize))
                    {
                        data["firstKeptEntryId"] = entry.id.as_str().into();
                    }
                    let remote = &v["preserveData"]["openaiRemoteCompaction"]["replacementHistory"];
                    let target = if remote.is_array() {
                        native::replacement(&body, remote, &mut data);
                        text(&v, "providerReplayThroughEntryId")
                    } else {
                        text(&data, "firstKeptEntryId")
                    };
                    let first = keep(&tree, parent.as_deref(), target, remote.is_array());
                    if remote.is_array() || first != target {
                        data["plyKeep"] = first.into();
                    }
                }
                recorded = matches!(typ, "custom_message" | "branch_summary");
                session.event(&db, &key, typ, &body, &data, time)?;
            }
            _ => {}
        }
        tree.push(Node {
            id,
            parent,
            parts,
            reset: typ == "reset_boundary",
            shell: text(message, "role") == "bashExecution",
            recorded: recorded || parts > 0,
        });
    }
    // OMP stores a tree in append order. Keep every alternate branch searchable,
    // but only replay the final leaf's ancestry, stopping at the last /clear.
    if branched {
        let mut cursor = prev;
        let mut mark=db.prepare_cached("UPDATE events SET data=json_set(data,'$.plyInactive',json(?)) WHERE key=? AND coalesce(json_extract(data,'$.plyInactive'),0)<>?")?;
        for node in tree.into_iter().rev() {
            let inactive = cursor.as_ref() != Some(&node.id);
            if !inactive {
                cursor = if node.reset { None } else { node.parent };
            }
            let key = format!("i:{}:{}", session.id, node.id);
            let mut update = |key: &str| {
                mark.execute(params![
                    if inactive { "true" } else { "false" },
                    key,
                    inactive
                ])
            };
            update(&key)?;
            for i in 1..=node.parts {
                update(&format!("{key}:{i}"))?;
            }
            if node.shell {
                update(&format!("{key}:call"))?;
            }
        }
    }
    if !slot.is_empty() {
        session.title = slot;
    }
    if session.title.is_empty() && !session.parent.is_empty() {
        session.title = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
    }
    let count = session.finish(&db, &path_key)?;
    db.commit()?;
    store.report.events += count;
    store.report.sessions += 1;
    Ok(())
}
fn blob(path: &Path, hash: &str) -> Option<PathBuf> {
    if hash.len() != 64 || !hash.bytes().all(|x| x.is_ascii_hexdigit()) {
        return None;
    }
    let root = path
        .ancestors()
        .find(|p| p.file_name().is_some_and(|x| x == "sessions"))
        .and_then(Path::parent)
        .map(Path::to_owned)
        .or_else(|| env::home_dir().map(|home| home.join(".local/share/omp")))?;
    let file = root.join("blobs").join(hash);
    (file.is_file() && fs::File::open(&file).is_ok()).then_some(file)
}
pub(super) fn append_content(out: &mut String, v: &Value) {
    if let Some(body) = v.as_str() {
        out.push_str(body);
    }
    if let Some(parts) = v.as_array() {
        for part in parts {
            if matches!(text(part, "type"), "text" | "input_text" | "output_text") {
                out.push_str(text(part, "text"));
            } else if let Some(s) = part.as_str() {
                out.push_str(s);
            }
        }
    }
}
