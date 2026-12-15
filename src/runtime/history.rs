use super::meter::Meter;
use crate::{Result, catalog::route, db, emit, provider::acp_profile};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    env, io,
    path::Path,
};

// A queued input belongs where it was delivered, not where it was enqueued.
const EVENTS: &str = "SELECT e.seq,coalesce(u.seq,e.seq),coalesce(u.kind,e.kind),coalesce(u.body,e.body),
    CASE WHEN u.seq IS NULL THEN e.data ELSE u.data END,e.time
    FROM events e LEFT JOIN events u ON e.kind='delivery' AND u.seq=json_extract(e.data,'$.seq') AND u.agent=e.agent
    WHERE e.agent=?1 AND e.seq>?2 AND e.kind IN ('delivery','user','assistant','tool_call','tool_result','tool','session','usage','context')
    AND (e.kind!='user' OR NOT EXISTS (SELECT 1 FROM inbox WHERE seq=e.seq)) ORDER BY e.seq";

#[derive(Default)]
struct Edits {
    hidden: HashSet<i64>,
    text: HashMap<i64, String>,
}

impl Edits {
    fn load(db: &Connection, agent: &str) -> Result<Self> {
        let mut edits = Self::default();
        let mut stmt = db.prepare_cached(
            "SELECT data FROM events WHERE agent=? AND kind='context' ORDER BY seq",
        )?;
        let mut rows = stmt.query([agent])?;
        while let Some(row) = rows.next()? {
            let data: Value = serde_json::from_slice(row.get_ref(0)?.as_bytes()?)?;
            let ids = data["ids"].as_array().ok_or("invalid context edit")?;
            for id in ids.iter().filter_map(Value::as_i64) {
                match data["op"].as_str() {
                    Some("drop") => {
                        edits.hidden.insert(id);
                    }
                    Some("restore") => {
                        edits.hidden.remove(&id);
                        edits.text.remove(&id);
                    }
                    Some("replace") => {
                        edits.text.insert(
                            id,
                            data["text"].as_str().ok_or("missing replacement")?.into(),
                        );
                    }
                    _ => return Err("unrecognized context edit".into()),
                }
            }
        }
        Ok(edits)
    }
}

struct Entry {
    seq: i64,
    group: i64,
    slot: usize,
    edited: bool,
    hidden: bool,
}

pub(super) struct History {
    pub model: String,
    pub messages: Vec<Value>,
    pub session: Option<String>,
    pub meter: Meter,
    pending_feedback: bool,
    cursor: i64,
    edits: Edits,
    entries: Vec<Entry>,
    calls: VecDeque<(String, String)>,
}

fn inline_image(mut item: Value) -> Option<Value> {
    if item["type"] != "image" || !item["data"].is_string() {
        return None;
    }
    let mut image = json!({"mime":item["mimeType"]});
    image["data"] = item["data"].take();
    Some(image)
}

pub(super) fn model_image(item: &Value) -> bool {
    matches!(
        item["mime"].as_str(),
        Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
    )
}

fn attachments(data: &mut Value, body: &mut String) -> Vec<Value> {
    let mut media = Vec::new();
    if let Some(items) = data.get_mut("attachments").and_then(Value::as_array_mut) {
        for value in items.drain(..) {
            let mut item = if value.is_string() {
                json!({"path":value})
            } else {
                value
            };
            if let Some(path) = item["path"].as_str() {
                let file = Path::new(path);
                if !file.is_file() {
                    body.push_str(&format!("\n[Attachment unavailable: {path}]"));
                    continue;
                }
                if !item["mime"].is_string() {
                    let mime = match file
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "png" => "image/png",
                        "jpg" | "jpeg" => "image/jpeg",
                        "gif" => "image/gif",
                        "webp" => "image/webp",
                        _ => "application/octet-stream",
                    };
                    item["mime"] = mime.into();
                }
            }
            if model_image(&item) {
                media.push(item);
            } else if let Some(path) = item["path"].as_str() {
                body.push_str(&format!("\n[Attachment: {path}]"));
            }
        }
    }
    if let Some(items) = data
        .pointer_mut("/message/content")
        .and_then(Value::as_array_mut)
    {
        media.extend(items.drain(..).filter_map(inline_image));
    }
    if let Some(item) = data.get_mut("content").filter(|c| c.is_object()) {
        media.extend(inline_image(item.take()));
    }
    media
}

impl History {
    pub fn new(db: &Connection, agent: &str) -> Result<Self> {
        let model: String =
            db.query_row("SELECT model FROM agents WHERE id=?", [agent], |r| r.get(0))?;
        Ok(Self {
            meter: Meter::new(db, &model)?,
            model,
            session: None,
            messages: Vec::new(),
            cursor: 0,
            edits: Edits::default(),
            entries: Vec::new(),
            calls: VecDeque::new(),
            pending_feedback: false,
        })
    }

    fn interrupted(&mut self) {
        // A killed process may have executed a side effect. Never rerun a call just to repair the protocol.
        for (id, name) in self.calls.drain(..) {
            self.messages.push(json!({"role":"tool","id":id,"name":name,"isError":true,
                "content":"Interrupted before a result was recorded. Execution status is unknown."}));
        }
    }

    pub fn refresh(&mut self, db: &Connection, agent: &str, inspect: bool) -> Result<()> {
        let tx = if db.is_autocommit() {
            Some(db.unchecked_transaction()?)
        } else {
            None
        };
        if self.cursor > 0
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE agent=? AND seq>? AND kind='context')",
                (agent, self.cursor),
                |r| r.get::<_, bool>(0),
            )?
        {
            *self = Self::new(db, agent)?;
        }
        if self.cursor == 0 {
            self.edits = Edits::load(db, agent)?;
        }
        let profile = acp_profile(&self.model);
        let mut stmt = db.prepare_cached(EVENTS)?;
        let mut rows = stmt.query((agent, self.cursor))?;
        while let Some(row) = rows.next()? {
            self.cursor = row.get(0)?;
            let seq: i64 = row.get(1)?;
            let kind = row.get_ref(2)?.as_str()?;
            let mut data = match row.get_ref(4)?.as_bytes_or_null()? {
                Some(bytes) => serde_json::from_slice::<Value>(bytes)?,
                None => Value::Null,
            };
            if data["plywakeInactive"] == true {
                continue;
            }
            if self.session.is_some()
                && matches!(kind, "usage" | "assistant")
                && data["model"]
                    .as_str()
                    .is_some_and(|m| acp_profile(m) != profile)
            {
                self.session = None;
            }
            match kind {
                "context" => {
                    self.session = None;
                    continue;
                }
                "session" => {
                    self.session = if profile == Some(data["profile"].as_str().unwrap_or("agy")) {
                        Some(row.get(3)?)
                    } else {
                        None
                    };
                    continue;
                }
                "usage" => {
                    self.pending_feedback =
                        data["request_ms"].is_u64() || data["agy_turn_ms"].is_u64();
                    self.meter.record(data);
                    continue;
                }
                "tool" => self.pending_feedback = false,
                "delivery" => return Err("missing delivered input".into()),
                "user" if self.cursor != seq && data["mode"] != "steer" => {
                    self.meter.start(row.get(5)?)
                }
                _ => (),
            }
            let group = data["group"].as_i64().unwrap_or(seq);
            let hidden = self.edits.hidden.contains(&group);
            if hidden && !inspect {
                continue;
            }
            let edited = self.edits.text.contains_key(&seq);
            let mut body = match self.edits.text.get(&seq) {
                Some(text) => text.clone(),
                None => row.get(3)?,
            };
            let mut msg = json!({});
            let mut media = if edited {
                Vec::new()
            } else {
                attachments(&mut data, &mut body)
            };
            let paired = kind == "tool"
                && self
                    .calls
                    .front()
                    .is_some_and(|(id, _)| data["id"] == id.as_str());
            if !paired {
                self.interrupted();
            }
            match kind {
                "assistant" => {
                    if let Some(ttl) = data.pointer("/native/usage/cttl") {
                        self.meter.writes_by_ttl = ttl.clone();
                    }
                    msg["role"] = "assistant".into();
                    if let Some(calls) = data.get_mut("calls").filter(|c| c.is_array()) {
                        for call in calls.as_array().unwrap() {
                            self.calls.push_back((
                                call["id"].as_str().ok_or("missing tool id")?.into(),
                                call["name"].as_str().ok_or("missing tool name")?.into(),
                            ));
                        }
                        msg["calls"] = calls.take();
                    }
                    if !edited
                        && data["model"]
                            .as_str()
                            .is_some_and(|m| route(m) == route(&self.model))
                        && let Some(native) = data.get_mut("native")
                    {
                        msg["native"] = native.take();
                    }
                }
                "tool" if paired => {
                    let (id, name) = self.calls.pop_front().unwrap();
                    msg = json!({"role":"tool","id":id,"name":name,"isError":data["isError"]});
                    if !edited
                        && let Some(items) = data.get_mut("media").and_then(Value::as_array_mut)
                    {
                        media.append(items);
                    }
                }
                "user" => {
                    msg["role"] = "user".into();
                    // A final answer has no tool result to carry its measurements.
                    if std::mem::take(&mut self.pending_feedback) {
                        msg["previous_request"] = self.meter.last.clone();
                    } else if let Some(feedback) = data.get_mut("previous_request") {
                        msg["previous_request"] = feedback.take();
                    }
                    if let Some(sender) = data["sender"].as_str() {
                        body.insert_str(0, &format!("[From {sender}]\n"));
                    }
                }
                _ => {
                    msg["role"] = "user".into();
                    msg["recorded_kind"] = kind.into();
                    body.insert_str(0, &format!("[Recorded {kind}]\n"));
                }
            }
            if !media.is_empty() {
                msg["media"] = Value::Array(media);
            }
            msg["timestamp"] = row.get::<_, i64>(5)?.into();
            msg["content"] = Value::String(body);
            if inspect {
                self.entries.push(Entry {
                    seq,
                    group,
                    slot: self.messages.len(),
                    edited,
                    hidden,
                });
            }
            self.messages.push(msg);
        }
        drop(rows);
        if let Some(tx) = tx {
            tx.commit()?;
        }
        Ok(())
    }
}

pub fn fork(db: &Connection, from: &str, to: &str) -> Result<()> {
    let mut history = History::new(db, from)?;
    history.refresh(db, from, false)?;
    history.interrupted();
    let mut group = 0;
    for mut msg in history.messages {
        let map = msg.as_object_mut().unwrap();
        let mut kind = map.remove("role").unwrap();
        let mut body = map.remove("content").unwrap();
        map.remove("timestamp");
        if let Some(original) = map.remove("recorded_kind") {
            kind = original;
            if let Value::String(text) = &mut body {
                text.drain(..format!("[Recorded {}]\n", kind.as_str().unwrap()).len());
            }
        }
        match kind.as_str() {
            Some("assistant") => {
                map.insert("model".into(), history.model.as_str().into());
            }
            Some("tool") if map.contains_key("id") => {
                map.insert("group".into(), group.into());
            }
            _ => (),
        }
        if !map.contains_key("id")
            && let Some(media) = map.remove("media")
        {
            map.insert("attachments".into(), media);
        }
        let seq = emit(
            db,
            to,
            kind.as_str().unwrap(),
            body.as_str().unwrap(),
            Some(&msg),
        )?;
        if kind == "assistant" {
            group = seq;
        }
    }
    Ok(())
}

const HELP: &str = "context list [ID ...] | read [ID ...] | meter | drop ID ... | replace ID TEXT|- | restore ID ...\nIDs are event sequence numbers or inclusive A..B ranges. Drop/restore act on entire tool exchanges. Replace edits only the chosen message, removing its media. Originals stay in the transcript. Changes apply on the next inference; for Antigravity the next user turn starts a new AGY session with the edited history.";

fn select(entries: &[Entry], ids: &[String]) -> Result<HashSet<i64>> {
    let mut selected = HashSet::new();
    for arg in ids {
        let (start, end) = arg.split_once("..").unwrap_or((arg, arg));
        let range = start.parse::<i64>()?..=end.parse::<i64>()?;
        let mut found = false;
        for e in entries.iter().filter(|e| range.contains(&e.seq)) {
            selected.insert(e.seq);
            found = true;
        }
        if !found {
            return Err(format!("no context entry for {arg}").into());
        }
    }
    Ok(selected)
}

pub fn context(args: &[String]) -> Result<Value> {
    let Some((op, args)) = args.split_first() else {
        return Ok(HELP.into());
    };
    if matches!(op.as_str(), "help" | "--help" | "-h") {
        return Ok(HELP.into());
    }
    let agent = env::var("PLYWAKE_AGENT")?;
    let conn = db()?;
    let mut history = History::new(&conn, &agent)?;
    history.refresh(&conn, &agent, true)?;
    let entries = &history.entries;
    match op.as_str() {
        "meter" if args.is_empty() => {
            let mut meter = history.meter.report(&history.model);
            if let Some((_, pricing)) = super::meter::catalog(&history.model) {
                meter["context_pricing"] = pricing.into();
            }
            let mut count = 0;
            let mut bytes = 0;
            for e in entries.iter().filter(|e| !e.hidden) {
                count += 1;
                bytes += history.messages[e.slot]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .len();
            }
            meter["messages"] = count.into();
            meter["text_bytes"] = bytes.into();
            Ok(meter)
        }
        "list" | "read" => {
            let ids = select(entries, args)?;
            eprintln!("Context: {}", history.meter.snapshot());
            let mut values = Vec::new();
            for e in entries
                .iter()
                .filter(|e| ids.is_empty() || ids.contains(&e.seq))
            {
                let msg = &mut history.messages[e.slot];
                let mut row = json!({"id":e.seq,"group":e.group,"role":msg["role"],"edited":e.edited,"hidden":e.hidden});
                if op == "read" {
                    msg.as_object_mut().unwrap().remove("native");
                    row["message"] = msg.take();
                } else {
                    let text = msg["content"].as_str().unwrap_or_default();
                    row["bytes"] = text.len().into();
                    row["preview"] = text.chars().take(96).collect::<String>().into();
                    row["images"] = msg["media"].as_array().map_or(0, Vec::len).into();
                }
                values.push(row);
            }
            Ok(Value::Array(values))
        }
        "drop" | "restore" | "replace" if !args.is_empty() => {
            let mut edit = json!({"op":op});
            let mut ids = if op == "replace" {
                let [id, text] = args else {
                    return Err(HELP.into());
                };
                let id = id.parse::<i64>()?;
                if !entries.iter().any(|e| e.seq == id) {
                    return Err("no such context entry".into());
                }
                let text = if text == "-" {
                    io::read_to_string(io::stdin().lock())?
                } else {
                    text.clone()
                };
                if text.is_empty() {
                    return Err("replacement is empty; use context drop instead".into());
                }
                edit["text"] = text.into();
                vec![id]
            } else {
                let selected = select(entries, args)?;
                let groups: HashSet<_> = entries
                    .iter()
                    .filter(|e| selected.contains(&e.seq))
                    .map(|e| e.group)
                    .collect();
                entries
                    .iter()
                    .filter(|e| groups.contains(&e.group))
                    .map(|e| e.seq)
                    .collect()
            };
            ids.sort_unstable();
            edit["ids"] = json!(ids);
            emit(&conn, &agent, "context", "", Some(&edit))?;
            Ok(
                json!({"op":op,"ids":ids,"before_next_inference":history.meter.snapshot(),
                "cache_impact":"The next request may have to reprocess everything from the earliest edit onward."}),
            )
        }
        _ => Err(HELP.into()),
    }
}
