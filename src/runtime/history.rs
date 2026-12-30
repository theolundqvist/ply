use super::meter::Meter;
use crate::{
    Result,
    catalog::route,
    db, emit,
    provider::{Session, acp_profile},
    registry::agy_profile,
};
use jiff::{
    Timestamp,
    civil::Date,
    tz::{Offset, TimeZone},
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    env, io,
    path::Path,
};

// A queued input belongs where it was delivered, not where it was enqueued.
const EVENTS: &str = "SELECT e.seq,coalesce(u.seq,e.seq),coalesce(u.kind,e.kind),coalesce(u.body,e.body),
    CASE WHEN u.seq IS NULL THEN e.data ELSE u.data END,e.time,
    CASE WHEN e.kind='delivery' THEN json_extract(e.data,'$.model') END,
    CASE WHEN e.kind='delivery' THEN json_extract(e.data,'$.sent') END
    FROM events e LEFT JOIN events u ON u.seq=CASE WHEN e.kind='delivery' THEN json_extract(e.data,'$.seq') END AND u.agent=e.agent
    WHERE e.agent=?1 AND e.seq>?2 AND e.kind IN ('delivery','user','assistant','tool_call','tool_result','tool','session','usage','context','branch_summary','custom_message','notice')
    AND (e.kind!='session' OR e.key IS NULL)
    AND (e.kind!='user' OR NOT EXISTS (SELECT 1 FROM inbox WHERE seq=e.seq)) ORDER BY e.seq";

const BOUNDARY: &str = "SELECT seq,seq,kind,body,data,time,
    CASE WHEN key IS NULL THEN json_extract(data,'$.keep_from')
         WHEN kind='reset_boundary' THEN json_extract(data,'$.plyAfter')
         ELSE coalesce(json_extract(data,'$.plyKeep'),json_extract(data,'$.firstKeptEntryId')) END
    FROM events WHERE agent=? AND kind IN ('compaction','reset_boundary','context')
    AND kind!='context' AND NOT coalesce(json_extract(data,'$.plyInactive'),0)
    ORDER BY seq DESC LIMIT 1";

pub(crate) fn replay_start(
    db: &Connection,
    agent: &str,
    marker: &rusqlite::Row<'_>,
) -> Result<i64> {
    let end = marker.get(0)?;
    if let rusqlite::types::ValueRef::Integer(keep) = marker.get_ref(6)? {
        return Ok(keep - 1);
    }
    let Some(id) = marker
        .get_ref(6)?
        .as_str_or_null()?
        .filter(|s| !s.is_empty())
    else {
        return Ok(end);
    };
    let lookup = |id: &str| {
        db.prepare_cached(
            "SELECT seq,coalesce(json_extract(data,'$.plyInactive'),0) FROM events
             WHERE agent=?1 AND seq=coalesce((SELECT seq FROM events WHERE key=?2),
                                              (SELECT seq FROM events WHERE key=?2||':1'))",
        )?
        .query_row((agent, format!("i:{agent}:{id}")), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
        })
        .optional()
    };
    let mut first = lookup(id)?;
    if marker.get_ref(2)?.as_str()? == "reset_boundary" {
        return Ok(first.map_or(end, |(seq, _)| seq));
    }
    // Older imports skipped settings entries, which OMP can name as the first kept entry.
    if first.is_none()
        && let Some(child) = db
            .prepare_cached(
                "SELECT json_extract(data,'$.id') FROM events WHERE agent=?1 AND seq<?2
                 AND json_extract(data,'$.parentId')=?3 AND NOT coalesce(json_extract(data,'$.plyInactive'),0)
                 ORDER BY seq DESC LIMIT 1",
            )?
            .query_row((agent, end, id), |r| r.get::<_, String>(0))
            .optional()?
    {
        first = lookup(&child)?;
    }
    Ok(match first {
        Some((seq, false)) if seq < end => seq - 1,
        _ => end,
    })
}

fn resume_start(db: &Connection, agent: &str) -> Result<i64> {
    let Some((seq, profile)) = db
        .prepare_cached(
            "SELECT seq,coalesce(json_extract(data,'$.profile'),'agy') FROM events
             WHERE seq=(SELECT max(seq) FROM events WHERE agent=? AND kind='session')
             AND key IS NULL AND body<>'' AND json_extract(data,'$.imported')=1",
        )?
        .query_row([agent], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .optional()?
    else {
        return Ok(0);
    };
    if !agy_profile(&profile) {
        return Ok(0);
    }
    let mut changes = db.prepare_cached(
        "SELECT kind,json_extract(data,'$.model') FROM events
         WHERE agent=? AND seq>? AND kind IN ('context','usage','assistant')",
    )?;
    let mut rows = changes.query((agent, seq))?;
    while let Some(row) = rows.next()? {
        if row.get_ref(0)?.as_str()? == "context"
            || row
                .get_ref(1)?
                .as_str_or_null()?
                .is_some_and(|m| acp_profile(m).is_none())
        {
            return Ok(0);
        }
    }
    Ok(seq - 1)
}

#[derive(Default)]
struct Edits {
    hidden: HashSet<i64>,
    text: HashMap<i64, String>,
}

impl Edits {
    fn load(db: &Connection, agent: &str) -> Result<Self> {
        let mut edits = Self::default();
        let mut stmt = db.prepare_cached(
            "SELECT data FROM events WHERE agent=? AND kind IN ('compaction','reset_boundary','context')
             AND kind='context' ORDER BY seq",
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

#[derive(Clone, Copy, PartialEq)]
enum Replay {
    Transcript,
    Fork,
    Inspect,
    Prompt,
    Resume,
}

struct Entry {
    seq: i64,
    group: i64,
    slot: usize,
    edited: bool,
    hidden: bool,
}

struct MessageClock {
    after: i64,
    zone: TimeZone,
    day: Option<(Date, Offset)>,
}

impl MessageClock {
    fn stamp(&mut self, millis: i64, body: &mut String) -> Result<()> {
        let local = Timestamp::from_millisecond(millis)?.to_zoned(self.zone.clone());
        let day = (local.date(), local.offset());
        let label = if self.day.replace(day) == Some(day) {
            format!(
                "[{:02}:{:02}:{:02}]\n",
                local.hour(),
                local.minute(),
                local.second()
            )
        } else {
            format!(
                "[{} Europe/Stockholm {}]\n",
                local.strftime("%F %T"),
                local.strftime("%:z")
            )
        };
        body.insert_str(0, &label);
        Ok(())
    }
}

pub(super) struct History {
    pub model: String,
    pub messages: Vec<Value>,
    pub session: Option<Session>,
    pub meter: Meter,
    clock: MessageClock,
    pub(super) prompt: Option<super::prompt::Prompt>,
    pending_feedback: bool,
    recent_turn: Option<(i64, usize)>,
    pub(super) handoff: Option<i64>,
    pub(super) cache: Option<(i64, i64)>,
    pub(super) cursor: i64,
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

fn image_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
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
            if item["mime"].as_str().is_some_and(image_mime) {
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

pub(super) fn changed(db: &Connection, agent: &str, cursor: i64) -> Result<bool> {
    Ok(db.prepare_cached("SELECT 1 FROM events WHERE agent=? AND seq>? AND kind IN ('compaction','reset_boundary','context')")?.exists((agent, cursor))?)
}

pub(super) fn handoff_candidates(db: &Connection, agent: &str) -> Result<Vec<i64>> {
    let mut boundary = db.prepare_cached(BOUNDARY)?;
    let mut markers = boundary.query([agent])?;
    let start = match markers.next()? {
        Some(marker) => replay_start(db, agent, marker)?,
        None => 0,
    };
    let edits = Edits::load(db, agent)?;
    let mut stmt = db.prepare_cached(
        "SELECT seq,kind,CASE WHEN kind IN ('tool','tool_result','tool_call')
             THEN coalesce(json_extract(data,'$.group'),seq) ELSE seq END
         FROM events e WHERE agent=? AND seq>?
           AND (kind IN ('assistant','tool','tool_result','tool_call')
                OR (kind='delivery' AND json_extract(data,'$.model') IS NOT NULL)
                OR (kind='user' AND NOT EXISTS (SELECT 1 FROM inbox WHERE seq=e.seq)
                    AND json_extract(data,'$.mode') IS NOT 'steer'))
           AND (key IS NULL OR NOT coalesce(json_extract(data,'$.plyInactive'),0))
           AND json_extract(data,'$.handoff') IS NULL
           AND json_extract(data,'$.fragment') IS NOT 1
         ORDER BY seq DESC",
    )?;
    let mut rows = stmt.query((agent, start))?;
    let mut protected = HashSet::new();
    let mut candidates = Vec::new();
    let mut recent = true;
    let mut replies = 0;
    while let Some(row) = rows.next()? {
        let kind = row.get_ref(1)?.as_str()?;
        if matches!(kind, "delivery" | "user") {
            recent = false;
            continue;
        }
        let seq = row.get(0)?;
        let group = row.get::<_, i64>(2)?;
        if edits.hidden.contains(&group) {
            continue;
        }
        // A single user task can span the whole window. Always keep its last exchanges intact.
        if (recent && replies < 3) || edits.text.contains_key(&seq) {
            protected.insert(group);
        } else {
            candidates.push((seq, group));
        }
        replies += usize::from(kind == "assistant");
    }
    Ok(candidates
        .into_iter()
        .rev()
        .filter_map(|(seq, group)| (!protected.contains(&group)).then_some(seq))
        .collect())
}

impl History {
    pub fn new(db: &Connection, agent: &str) -> Result<Self> {
        let (model, after): (String, i64) = db.query_row(
            "SELECT model,(SELECT CAST(value AS INTEGER) FROM settings WHERE key='clock_after') FROM agents WHERE id=?",
            [agent], |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(Self {
            meter: Meter::new(db, &model)?,
            clock: MessageClock {
                after,
                zone: TimeZone::get("Europe/Stockholm")?,
                day: None,
            },
            model,
            session: None,
            messages: Vec::new(),
            cursor: 0,
            prompt: None,
            edits: Edits::default(),
            entries: Vec::new(),
            calls: VecDeque::new(),
            pending_feedback: false,
            recent_turn: None,
            handoff: None,
            cache: None,
        })
    }

    pub(super) fn older_turns(
        &mut self,
        db: &Connection,
        agent: &str,
    ) -> Result<(i64, Vec<Value>)> {
        self.replay(db, agent, Replay::Transcript, &[])?;
        let Some((keep, cut)) = self.recent_turn.filter(|(_, cut)| *cut > 0) else {
            return Err("No older turns to summarize. The latest turn is kept intact.".into());
        };
        self.messages.truncate(cut);
        if cut == 1 && self.messages[0]["recorded_kind"] == "compaction" {
            return Err("No new turns to summarize.".into());
        }
        Ok((keep, std::mem::take(&mut self.messages)))
    }

    fn interrupted(&mut self) {
        // A killed process may have executed a side effect. Never rerun a call just to repair the protocol.
        for (id, name) in self.calls.drain(..) {
            self.messages.push(json!({"role":"tool","id":id,"name":name,"isError":true,
                "content":"Interrupted before a result was recorded. Execution status is unknown."}));
        }
    }

    pub fn refresh(&mut self, db: &Connection, agent: &str, inspect: bool) -> Result<()> {
        let mode = if inspect {
            Replay::Inspect
        } else if self.handoff.is_none() && acp_profile(&self.model).is_some() {
            Replay::Resume
        } else {
            Replay::Prompt
        };
        self.replay(db, agent, mode, &[])
    }

    pub(super) fn idle_index(&mut self, eligible: &[i64]) -> String {
        use std::fmt::Write;
        let mut index = String::new();
        for entry in self.entries.iter().filter(|e| !e.hidden) {
            let msg = &self.messages[entry.slot];
            let origin = msg["origin"].as_str().unwrap_or("system");
            let body = msg["content"].as_str().unwrap_or_default();
            let editable = eligible.binary_search(&entry.seq).is_ok();
            if origin == "human" || (origin == "assistant" && !editable) || entry.edited {
                writeln!(index, "{} {origin}: {body}", entry.seq).unwrap();
            } else {
                let mark = if editable { "*" } else { "" };
                let preview = preview(msg);
                let images = msg["media"].as_array().map_or(0, Vec::len);
                write!(index, "{}{mark} {origin} {}B", entry.seq, body.len()).unwrap();
                if entry.seq != entry.group {
                    write!(index, " group={}", entry.group).unwrap();
                }
                if images > 0 {
                    write!(index, " images={images}").unwrap();
                }
                writeln!(index, ": {preview}").unwrap();
            }
        }
        self.messages.clear();
        self.entries.clear();
        index
    }

    pub(super) fn restart(&mut self, db: &Connection, agent: &str) -> Result<()> {
        *self = Self::new(db, agent)?;
        self.replay(db, agent, Replay::Prompt, &[])
    }

    // Stage a reversible context drop without touching the transcript. Rebuild
    // through normal replay so interrupted calls and delivery ordering survive.
    pub(super) fn overflow_retry(&mut self, db: &Connection, agent: &str) -> Result<Vec<i64>> {
        let Some((_, cut)) = self.recent_turn else {
            return Ok(Vec::new());
        };
        let mut protected = HashSet::new();
        for entry in &self.entries {
            let m = &self.messages[entry.slot];
            // Cross-provider tools are recorded as user-role messages. Never
            // infer their type from the text, which a user can also supply.
            let tool = matches!(
                m["recorded_kind"].as_str(),
                Some("tool" | "tool_call" | "tool_result")
            ) || m["role"] == "tool"
                || (m["role"] == "assistant"
                    && m["content"] == ""
                    && m["calls"].as_array().is_some_and(|c| !c.is_empty()));
            if entry.slot >= cut || entry.edited || !tool {
                protected.insert(entry.group);
            }
        }
        let ids: Vec<_> = self
            .entries
            .iter()
            .filter(|e| !protected.contains(&e.group))
            .map(|e| e.seq)
            .collect();
        if !ids.is_empty() {
            let retry = Self::new(db, agent)?;
            if retry.model != self.model {
                return Ok(Vec::new());
            }
            *self = retry;
            self.replay(db, agent, Replay::Transcript, &ids)?;
        }
        Ok(ids)
    }

    fn replay(&mut self, db: &Connection, agent: &str, mode: Replay, omit: &[i64]) -> Result<()> {
        let resume = mode == Replay::Resume;
        let tx = if db.is_autocommit() {
            Some(db.unchecked_transaction()?)
        } else {
            None
        };
        if self.cursor > 0 && changed(db, agent, self.cursor)? {
            *self = Self::new(db, agent)?;
        }
        let (mut boundary, mut markers);
        let mut summary = None;
        let mut start = self.cursor;
        let mut updates = VecDeque::new();
        if self.cursor == 0 {
            self.edits = Edits::load(db, agent)?;
            self.edits.hidden.extend(omit);
            boundary = db.prepare_cached(BOUNDARY)?;
            markers = boundary.query([agent])?;
            if let Some(marker) = markers.next()? {
                start = replay_start(db, agent, marker)?;
                if marker.get_ref(2)?.as_str()? == "compaction" {
                    summary = Some(marker);
                } else {
                    self.cursor = marker.get(0)?;
                }
            } else if resume {
                start = resume_start(db, agent)?;
            }
            if matches!(mode, Replay::Prompt | Replay::Resume) {
                updates = super::prompt::updates(db, agent, start)?;
            }
        }
        let mut stmt = db.prepare_cached(EVENTS)?;
        let mut rows = stmt.query((agent, start))?;
        while let Some(row) = if summary.is_some() {
            summary.take()
        } else {
            rows.next()?
        } {
            let cursor: i64 = row.get(0)?;
            while updates.front().is_some_and(|(after, _)| *after < cursor) {
                self.messages.push(updates.pop_front().unwrap().1);
            }
            self.cursor = self.cursor.max(cursor);
            let seq: i64 = row.get(1)?;
            let kind = row.get_ref(2)?.as_str()?;
            let mut data = match row.get_ref(4)?.as_bytes_or_null()? {
                Some(bytes) => serde_json::from_slice::<Value>(bytes)?,
                None => Value::Null,
            };
            if kind == "usage"
                && data["handoff"].is_i64()
                && self.handoff != data["handoff"].as_i64()
            {
                self.meter.charge(&data);
                continue;
            }
            if (data["handoff"].is_i64() && self.handoff != data["handoff"].as_i64())
                || (data["compact"] == "soft" && matches!(kind, "user" | "assistant"))
                || data["plyInactive"] == true
                || (kind == "custom_message"
                    && matches!(
                        data["customType"].as_str(),
                        Some("prewalk-plan" | "vibe-mode-context")
                    ))
            {
                continue;
            }
            if self.session.is_some()
                && matches!(kind, "usage" | "assistant")
                && data["model"]
                    .as_str()
                    .is_some_and(|m| acp_profile(m).is_none())
            {
                self.session = None;
            }
            match kind {
                "context" => {
                    self.session = None;
                    continue;
                }
                "session" => {
                    let profile = data["profile"].as_str().unwrap_or("agy");
                    let imported = data["imported"] == true;
                    self.session = if resume
                        && cursor == self.cursor
                        && agy_profile(profile)
                        && (imported || !row.get_ref(3)?.as_str()?.is_empty())
                    {
                        Some(Session {
                            profile: profile.to_owned(),
                            id: row.get(3)?,
                            imported,
                        })
                    } else {
                        None
                    };
                    continue;
                }
                "usage" => {
                    if data["failed"] == true && data["input"].is_null() {
                        continue;
                    }
                    self.pending_feedback =
                        data["request_ms"].is_u64() || data["agy_turn_ms"].is_u64();
                    if self.handoff.is_some() {
                        self.cache = super::cache_window(&data, row.get(5)?)
                            .map(|(_, expires)| (cursor, expires));
                    }
                    self.meter.record(data);
                    continue;
                }
                "tool" => self.pending_feedback = false,
                "assistant"
                    if data["quiet"] == true
                        || (data["fragment"] == true && mode != Replay::Fork) =>
                {
                    continue;
                }
                "delivery" => return Err("missing delivered input".into()),
                "user" if cursor != seq && data["mode"] != "steer" => self.meter.start(row.get(5)?),
                _ => (),
            }
            let group = data["group"].as_i64().unwrap_or(seq);
            let hidden = self.edits.hidden.contains(&group);
            if hidden && mode != Replay::Inspect {
                continue;
            }
            let edited = self.edits.text.contains_key(&seq);
            let mut body = match self.edits.text.get(&seq) {
                Some(text) => text.clone(),
                None => row.get(3)?,
            };
            if kind == "compaction" && !edited {
                if let Some(Value::String(replacement)) = data.get_mut("plyReplacement") {
                    body = std::mem::take(replacement);
                }
                if body.is_empty() && !data["attachments"].is_array() {
                    body.push_str(
                        "Earlier context was compacted; no readable summary is available.",
                    );
                }
            } else if matches!(kind, "branch_summary" | "custom_message") && body.is_empty() {
                continue;
            }
            if !edited && matches!(kind, "tool" | "tool_result") && data["preview"] != true {
                super::bash::shorten_recorded(&mut body)?;
            }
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
                    msg["role"] = "assistant".into();
                    if mode == Replay::Fork {
                        for key in ["reply_phase", "fragment", "source_text"] {
                            if let Some(value) = data.get_mut(key) {
                                msg[key] = value.take();
                            }
                        }
                    } else if !edited
                        && let Some(Value::String(source)) = data.get_mut("source_text")
                    {
                        body = std::mem::take(source);
                    }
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
                    if data["compact"] == "manual" {
                        body="Manual compaction requested. Available: ply context meter, list, drop, replace. Advisory priority: lower total cost while retaining user messages, goals, constraints, decisions, open work and recent evidence.".into();
                    } else if data["mode"] != "steer" {
                        self.recent_turn = Some((cursor, self.messages.len()));
                    }
                    // A final answer has no tool result to carry its measurements.
                    if std::mem::take(&mut self.pending_feedback) {
                        msg["previous_request"] = if self.meter.last.get("turn_usd").is_some() {
                            self.meter.brief()
                        } else {
                            self.meter.last.clone()
                        };
                    } else if let Some(feedback) = data.get_mut("previous_request") {
                        msg["previous_request"] = feedback.take();
                    }
                    if let Some(next) = row.get_ref(6)?.as_str_or_null()?
                        && let Some(previous) = self.meter.last["model"].as_str()
                        && route(previous) != route(next)
                    {
                        if let Some(feedback) = msg["previous_request"].as_object_mut() {
                            feedback.remove("context_reminder");
                        }
                        body.insert_str(
                            0,
                            &format!(
                                "[Ply model switch: {} → {}]\n",
                                route(previous),
                                route(next)
                            ),
                        );
                    }
                    if let Some(sender) = data["sender"].as_str() {
                        body.insert_str(0, &format!("[From {sender}]\n"));
                    }
                }
                "notice" => {
                    msg["role"] = "user".into();
                    body.insert_str(0, "[Ply notice]\n");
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
            if mode == Replay::Inspect {
                msg["origin"] = match kind {
                    "user" if data["compact"].is_string() => "system",
                    "user" => match data["sender"].as_str() {
                        Some(s) if s.starts_with("schedule:") => "schedule",
                        Some(s) if s.starts_with("job:") => "job",
                        Some(_) => "agent",
                        None => "human",
                    },
                    "assistant" => "assistant",
                    "tool" | "tool_call" | "tool_result" => "tool",
                    _ => "system",
                }
                .into();
            }
            let time = data["origin_time"].as_i64().unwrap_or(row.get(5)?);
            // Keep the pre-upgrade prefix byte-identical and native assistant history intact.
            if cursor > self.clock.after
                && matches!(mode, Replay::Prompt | Replay::Resume | Replay::Transcript)
                && matches!(kind, "user" | "tool" | "tool_result")
            {
                if let Some(sent) = row.get::<_, Option<i64>>(7)?
                    && time - sent >= 1000
                {
                    body.insert_str(
                        0,
                        &format!("[Queued {}s before delivery]\n", (time - sent) / 1000),
                    );
                }
                self.clock.stamp(time, &mut body)?;
            }
            msg["timestamp"] = time.into();
            msg["content"] = Value::String(body);
            self.entries.push(Entry {
                seq,
                group,
                slot: self.messages.len(),
                edited,
                hidden,
            });
            self.messages.push(msg);
        }
        self.messages
            .extend(updates.into_iter().map(|(_, msg)| msg));
        drop(rows);
        if let Some(tx) = tx {
            tx.commit()?;
        }
        Ok(())
    }
}

pub(crate) fn full_messages(db: &Connection, agent: &str) -> Result<Vec<Value>> {
    let mut history = History::new(db, agent)?;
    history.replay(db, agent, Replay::Prompt, &[])?;
    Ok(history.messages)
}

pub fn fork(db: &Connection, from: &str, to: &str) -> Result<()> {
    let mut history = History::new(db, from)?;
    history.replay(db, from, Replay::Fork, &[])?;
    history.interrupted();
    let mut group = 0;
    for mut msg in history.messages {
        let map = msg.as_object_mut().unwrap();
        let mut kind = map.remove("role").unwrap();
        let mut body = map.remove("content").unwrap();
        if let Some(time) = map.remove("timestamp") {
            map.insert("origin_time".into(), time);
        }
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

const HELP: &str = "ply context list [--origin SOURCE] [--largest N] [ID ...] | read [ID ...] | meter | drop ID ... | replace ID TEXT|- | restore ID ...
Origins: human, assistant, agent, job, schedule, tool, system. --largest ranks visible entries by estimated text and call size (bytes / 4, excludes images). Example: ply context list --origin tool --largest 10
IDs are event sequence numbers or inclusive A..B ranges. Drop/restore act on entire tool exchanges. Replace edits only the chosen message, removing its media.
These changes affect private model context only. Originals stay in ply agent logs. Use ply reply read SEQ for published replies.
Changes apply on the next inference; for Antigravity the next user turn starts a new AGY session with the edited history.";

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

fn preview(msg: &Value) -> String {
    let text = msg["content"].as_str().unwrap_or_default();
    let command = msg["calls"][0]["arguments"]["commands"][0]["command"].as_str();
    if text.is_empty()
        && let Some(command) = command
    {
        return command.chars().take(96).collect();
    }
    if msg["role"] == "tool"
        && let Ok(result) = serde_json::from_str::<Value>(text)
        && let Some(rows) = result["results"].as_array()
    {
        for row in rows {
            let stream = if row["exit"] == 0 { "stdout" } else { "stderr" };
            if let Some(output) = row[stream].as_str().filter(|s| !s.is_empty()) {
                return output.chars().take(96).collect();
            }
        }
    }
    text.chars().take(96).collect()
}

pub fn context(args: &[String]) -> Result<Value> {
    let Some((op, args)) = args.split_first() else {
        return Ok(HELP.into());
    };
    if matches!(op.as_str(), "help" | "--help" | "-h")
        || matches!(args, [flag] if matches!(flag.as_str(), "--help" | "-h"))
    {
        return Ok(HELP.into());
    }
    let agent = env::var("PLY_AGENT")?;
    let conn = db()?;
    let mut history = History::new(&conn, &agent)?;
    history.refresh(&conn, &agent, true)?;
    let entries = &history.entries;
    match op.as_str() {
        "meter" if args.is_empty() => {
            let mut meter = history.meter.report(&history.model);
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
            let mut args = args;
            let mut origin = None;
            let mut largest = None;
            while op == "list" && args.first().is_some_and(|s| s.starts_with("--")) {
                let [flag, value, rest @ ..] = args else {
                    return Err(HELP.into());
                };
                match flag.as_str() {
                    "--origin"
                        if matches!(
                            value.as_str(),
                            "human"
                                | "assistant"
                                | "agent"
                                | "job"
                                | "schedule"
                                | "tool"
                                | "system"
                        ) =>
                    {
                        origin = Some(value.as_str())
                    }
                    "--largest" => largest = Some(value.parse::<std::num::NonZeroUsize>()?.get()),
                    _ => return Err(HELP.into()),
                }
                args = rest;
            }
            let ids = select(entries, args)?;
            let published = conn
                .prepare_cached(
                    "SELECT seq,max(revision) FROM revisions WHERE agent=? GROUP BY seq",
                )?
                .query_map([&agent], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<HashMap<i64, i64>>>()?;
            eprintln!("Context: {}", history.meter.snapshot());
            let mut selected = entries
                .iter()
                .filter(|e| {
                    (ids.is_empty() || ids.contains(&e.seq)) && (largest.is_none() || !e.hidden)
                })
                .filter(|e| origin.is_none_or(|o| history.messages[e.slot]["origin"] == o))
                .map(|e| {
                    let msg = &history.messages[e.slot];
                    let bytes = msg["content"].as_str().unwrap_or_default().len();
                    let calls = msg["calls"].as_array().map_or(0, |calls| {
                        calls
                            .iter()
                            .filter_map(|call| call["arguments"]["commands"].as_array())
                            .flatten()
                            .filter_map(|cmd| cmd["command"].as_str())
                            .map(str::len)
                            .sum::<usize>()
                    });
                    (e, bytes, bytes + calls)
                })
                .collect::<Vec<_>>();
            if let Some(n) = largest {
                selected.sort_unstable_by_key(|(e, _, size)| (std::cmp::Reverse(*size), e.seq));
                selected.truncate(n);
            }
            let eligible = if env::var_os("PLY_HANDOFF").is_some() {
                Some(
                    handoff_candidates(&conn, &agent)?
                        .into_iter()
                        .collect::<HashSet<_>>(),
                )
            } else {
                None
            };
            let mut values = Vec::with_capacity(selected.len());
            for (e, bytes, size) in selected {
                let msg = &mut history.messages[e.slot];
                let mut row = json!({"id":e.seq,"group":e.group,"role":msg["role"],"origin":msg.as_object_mut().unwrap().remove("origin"),"estimated_tokens":size.div_ceil(4),"edited":e.edited,"hidden":e.hidden});
                if let Some(ids) = &eligible {
                    row["eligible"] = ids.contains(&e.seq).into();
                }
                if let Some(&revision) = published.get(&e.seq) {
                    row["published_revision"] = revision.into();
                }
                if op == "read" {
                    msg.as_object_mut().unwrap().remove("native");
                    row["message"] = msg.take();
                } else {
                    row["bytes"] = bytes.into();
                    row["preview"] = preview(msg).into();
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
                    return Err("replacement is empty; use ply context drop instead".into());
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
            if let Ok(seq) = env::var("PLY_HANDOFF") {
                let seq = seq.parse::<i64>()?;
                if !matches!(op.as_str(), "drop" | "replace") {
                    return Err(
                        "Use ply context drop or ply context replace when switching models".into(),
                    );
                }
                let allowed = handoff_candidates(&conn, &agent)?;
                let allowed: HashSet<_> = allowed.into_iter().collect();
                if let Some(id) = ids.iter().find(|id| !allowed.contains(id)) {
                    return Err(format!("Entry {id} is not eligible. Select individual IDs marked eligible in ply context list; ranges include protected entries too.").into());
                }
                let stage = if seq < 0 {
                    "INSERT INTO idle_edits(agent,data) SELECT agent,? FROM context_wakes WHERE after_seq=-? AND agent=?"
                } else {
                    "INSERT INTO handoff_edits(handoff,data) SELECT seq,? FROM model_handoffs WHERE seq=? AND agent=?"
                };
                if conn.execute(stage, (edit.to_string(), seq, &agent))? == 0 {
                    return Err("Context preparation cancelled".into());
                }
            } else {
                emit(&conn, &agent, "context", "", Some(&edit))?;
            }
            Ok(
                json!({"op":op,"ids":ids,"scope":"private_context","published":"unchanged",
                "before_next_inference":history.meter.snapshot(),
                "cache_impact":"The next request may have to reprocess everything from the earliest edit onward."}),
            )
        }
        _ => Err(HELP.into()),
    }
}
