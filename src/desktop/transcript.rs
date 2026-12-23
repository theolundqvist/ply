use super::{
    Connection, EVENT_FIELDS, PUBLIC_EVENT, Result, SUCCESSFUL_END, Value, json, revisions,
};
use crate::agents::row_value;
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;

const PAGE: usize = 100;
const PREVIEW: usize = 200;
// Collapsed chats can hide hundreds of events between two messages.
const DENSE: usize = 1500;
const DENSE_MESSAGES: usize = 30;
const VISIBLE: &str = "(kind IN ('user','shell','error','tool_call','media') OR (kind='assistant' AND body<>'') OR seq=?3)";

pub(crate) fn transcript(db: &Connection, req: &Value) -> Result<Value> {
    let id = req["agent"].as_str().ok_or("Missing session")?;
    if let Some(seq) = req["message"].as_i64() {
        let body: String = db.query_row(
            "SELECT body FROM events WHERE agent=? AND seq=? AND kind='user' AND json_extract(data,'$.sender') IS NULL",
            (id, seq), |r| r.get(0),
        )?;
        return Ok(Value::String(body));
    }
    let tx = db.unchecked_transaction()?;
    let legacy = tx.is_readonly(rusqlite::MAIN_DB)?
        && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='desktop_events')",
            [],
            |r| r.get::<_, bool>(0),
        )?;
    if legacy {
        tx.execute_batch("CREATE TEMP VIEW IF NOT EXISTS desktop_events AS SELECT *,0 revision,0 folded FROM chat_events")?;
    }
    let mut reply = page(&tx, id, req)?;
    if !legacy {
        reply["edit_head"] = revisions::head(&tx, id)?.into();
    }
    tx.commit()?;
    if let Some(events) = reply["events"].as_array_mut() {
        if req["tool_previews"] == true {
            clip(events);
        }
        super::inline_media(events, &mut (64 * 1024));
    }
    Ok(reply)
}

// Collapsed commands only show their first line. Keep commands with links whole
// because clients list the pull requests they mention.
pub(super) fn clip(events: &mut [Value]) {
    for event in events.iter_mut().filter(|e| e["kind"] == "shell") {
        if let Value::String(body) = &mut event["body"]
            && body.len() > PREVIEW
            && !body.contains("://")
        {
            body.truncate(body.floor_char_boundary(PREVIEW));
            event["clipped"] = true.into();
        }
    }
}

fn slice(
    db: &Connection,
    id: &str,
    cursor: i64,
    back: bool,
    limit: usize,
    delta: i64,
) -> Result<(Vec<Value>, bool)> {
    let ordering = if back {
        "<?2 ORDER BY seq DESC"
    } else {
        ">?2 ORDER BY seq"
    };
    // Windowed history omits end events. Use the completed_streams index
    // to check the next boundary even when it's outside the requested page.
    let mut stmt = db.prepare_cached(&format!(
        "{EVENT_FIELDS},revision,folded,
         coalesce(json_extract(data,'$.reply_phase'),CASE WHEN kind='assistant' AND key IS NULL AND body<>'' THEN (
             SELECT CASE WHEN {SUCCESSFUL_END} THEN 'final' WHEN b.kind='assistant' THEN 'progress' END FROM events b
             WHERE b.agent=events.agent AND b.seq>events.seq AND b.kind IN ('assistant','error','end')
             ORDER BY b.seq LIMIT 1
         ) END) reply_phase
         FROM desktop_events AS events WHERE agent=?1 AND {VISIBLE} AND {PUBLIC_EVENT} AND seq{ordering} LIMIT ?4"
    ))?;
    let mut rows = stmt.query((id, cursor, delta, limit + 1))?;
    let mut out: Vec<Value> = Vec::new();
    let mut more = false;
    let mut bytes = 0;
    let mut messages = 0;
    while let Some(row) = rows.next()? {
        if out.len() >= limit || limit == DENSE && messages >= DENSE_MESSAGES {
            more = true;
            break;
        }
        bytes += row.get_ref(2)?.as_bytes()?.len()
            + row.get_ref(3)?.as_bytes_or_null()?.map_or(0, <[u8]>::len);
        if bytes > 1024 * 1024 && !out.is_empty() {
            more = true;
            break;
        }
        let mut event = row_value(row)?;
        if event["kind"] == "delta" {
            let first = out.len();
            let mut deltas = db.prepare_cached(
                "SELECT seq,body,json_extract(data,'$.reply_phase') FROM events
                 WHERE agent=?1 AND kind='delta' AND seq>coalesce((SELECT max(seq) FROM events
                 WHERE agent=?1 AND kind IN ('assistant','error','end')),0) ORDER BY seq",
            )?;
            let mut chunks = deltas.query([id])?;
            while let Some(chunk) = chunks.next()? {
                let seq = chunk.get::<_, i64>(0)?;
                let phase = chunk.get_ref(2)?.as_str_or_null()?;
                if let Some(last) = out[first..].last_mut()
                    && last["reply_phase"].as_str() == phase
                    && let Value::String(body) = &mut last["body"]
                {
                    body.push_str(chunk.get_ref(1)?.as_str()?);
                    last["seq"] = seq.into();
                } else {
                    out.push(json!({"seq":seq,"kind":"delta","body":chunk.get_ref(1)?.as_str()?,"reply_phase":phase,"time":event["time"]}));
                }
            }
            if back {
                out[first..].reverse();
            }
            continue;
        }
        if matches!(event["kind"].as_str(), Some("shell" | "tool_call")) {
            event["lazy"] = true.into();
            if event["tool_started"].is_number() {
                let mut end=db.prepare_cached("SELECT coalesce(json_extract(data,'$.elapsed_ms'),json_extract(data,'$.observed_tool_ms')) FROM events
                    WHERE agent=?1 AND kind IN ('shell_end','tool_result') AND coalesce(json_extract(data,'$.toolCallId'),json_extract(data,'$.id'))=?2
                    AND json_extract(data,'$.index') IS ?3 AND seq>?4 ORDER BY seq LIMIT 1")?;
                if let Some(ms) = end
                    .query_row(
                        params![
                            id,
                            event["tool_id"].as_str(),
                            event["tool_index"].as_i64(),
                            row.get::<_, i64>(0)?
                        ],
                        |r| r.get::<_, Option<i64>>(0),
                    )
                    .optional()?
                {
                    event["tool_started"] = Value::Null;
                    event["tool_ms"] = ms.into();
                }
            }
        }
        messages += usize::from(match event["kind"].as_str() {
            Some("user") => event["sender"].is_null(),
            Some("assistant") => event["reply_phase"] != "progress",
            _ => false,
        });
        out.push(event);
    }
    if back {
        out.reverse();
    }
    Ok((out, more))
}

pub(super) fn page(db: &Connection, id: &str, req: &Value) -> Result<Value> {
    let before = req["before"].as_i64();
    let after = req["after"].as_i64();
    if let Some(q) = req["query"].as_str() {
        return find(db, id, q, before.unwrap_or(i64::MAX), req["tools"] == true);
    }
    let head: i64 = db.query_row(
        "SELECT coalesce(max(seq),0) FROM events WHERE agent=?",
        [id],
        |r| r.get(0),
    )?;
    if let Some(seq) = req["tool"].as_i64() {
        let mut reply = json!({"head":head});
        reply["events"] = Value::Array(results(db, id, seq)?);
        reply["input"] = db
            .query_row(
                "SELECT body FROM events WHERE agent=? AND seq=?",
                (id, seq),
                |r| r.get::<_, String>(0),
            )?
            .into();
        return Ok(reply);
    }
    let prompt = req["prompt"] == true;
    let around = if prompt {
        let direction = if after.is_some() {
            ">?2 ORDER BY seq"
        } else {
            "<?2 ORDER BY seq DESC"
        };
        db.query_row(&format!("SELECT seq FROM chat_events WHERE agent=?1 AND kind='user' AND json_extract(data,'$.sender') IS NULL AND seq{direction} LIMIT 1"),(id,after.or(before).unwrap_or(i64::MAX)),|r|r.get(0)).optional()?
    } else {
        req["around"].as_i64()
    };
    if prompt && around.is_none() {
        return Ok(json!({"prompt":null,"head":head,"events":[],"older":false,"newer":false}));
    }
    // Final answers supersede streaming deltas. Only replay the unfinished suffix.
    let delta:i64=db.query_row("SELECT coalesce(max(seq),0) FROM events WHERE agent=?1 AND kind='delta'
        AND seq>coalesce((SELECT max(seq) FROM events WHERE agent=?1 AND kind IN ('assistant','error','end')),0)",[id],|r|r.get(0))?;
    let (events, older, newer) = if let Some(seq) = around {
        let (mut prev, older) = slice(db, id, seq, true, PAGE / 2, delta)?;
        let (next, newer) = slice(
            db,
            id,
            seq.saturating_sub(1),
            false,
            PAGE - prev.len(),
            delta,
        )?;
        prev.extend(next);
        (prev, older, newer)
    } else if let Some(seq) = after {
        let (events, newer) = slice(db, id, seq, false, PAGE, delta)?;
        (events, seq > 0, newer)
    } else {
        let limit = if req["dense"] == true { DENSE } else { PAGE };
        let (events, older) = slice(db, id, before.unwrap_or(i64::MAX), true, limit, delta)?;
        (events, older, before.is_some_and(|seq| seq <= head))
    };
    let mut reply = json!({"older":older,"newer":newer,"head":head});
    if prompt {
        reply["prompt"] = around.into();
    }
    reply["events"] = Value::Array(events);
    Ok(reply)
}

fn results(db: &Connection, id: &str, seq: i64) -> Result<Vec<Value>> {
    let (shell,call,index,imported):(bool,Option<String>,Option<i64>,bool)=db.query_row(&format!("SELECT kind='shell',CASE WHEN kind='shell' THEN json_extract(data,'$.id') ELSE json_extract(data,'$.toolCallId') END,json_extract(data,'$.index'),key IS NOT NULL FROM events WHERE agent=? AND seq=? AND kind IN ('shell','tool_call') AND {PUBLIC_EVENT}"),(id,seq),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let mut stmt=db.prepare_cached(&format!("{EVENT_FIELDS} FROM events WHERE agent=?1 AND seq>?2 AND kind IN ('shell','tool_call','output','shell_end','tool_result','tool') AND (kind!='tool' OR key GLOB 'i:*') ORDER BY seq"))?;
    let mut rows = stmt.query((id, seq))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let kind = r.get_ref(1)?.as_str()?;
        if shell && imported && kind == "tool_result" {
            let mut row = row_value(r)?;
            row["kind"] = "output".into();
            row["tool_id"] = call.into();
            out.push(row);
            break;
        }
        if shell != matches!(kind, "shell" | "output" | "shell_end")
            || r.get_ref("tool_id")?.as_str_or_null()? != call.as_deref()
            || r.get::<_, Option<i64>>("tool_index")? != index
        {
            continue;
        }
        if matches!(kind, "shell" | "tool_call") {
            break;
        }
        out.push(row_value(r)?);
        if kind != "output" {
            break;
        }
    }
    Ok(out)
}

fn find(db: &Connection, id: &str, query: &str, before: i64, tools: bool) -> Result<Value> {
    let mut stmt=db.prepare_cached(&format!("SELECT seq,kind,body,
        CASE WHEN kind IN ('shell','output') OR (kind='tool' AND json_extract(data,'$.role')='bashExecution') THEN json_extract(data,'$.id') WHEN kind IN ('tool_call','tool_result','tool') THEN json_extract(data,'$.toolCallId') END,
        CASE WHEN kind IN ('shell','output') THEN json_extract(data,'$.index') END,
        CASE WHEN kind='user' THEN json_extract(data,'$.sender') END
        FROM desktop_events AS events WHERE agent=?1 AND (seq<?4 OR ?3) AND {PUBLIC_EVENT} AND (kind IN ('shell','tool_call')
            OR (?2 AND (kind IN ('user','error','media') OR (kind='assistant' AND body<>'')))
            OR (?3 AND (kind IN ('output','tool_result') OR (kind='tool' AND key GLOB 'i:*')))) ORDER BY seq DESC"))?;
    let mut rows = stmt.query((id, !tools, !query.is_empty(), before))?;
    let mut hits = Vec::new();
    let mut older = false;
    let mut pending = HashMap::new();
    let query = query.to_lowercase();
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let kind = row.get_ref(1)?.as_str()?;
        let body = row.get_ref(2)?.as_str()?;
        let result = matches!(kind, "output" | "tool_result" | "tool");
        let call = matches!(kind, "shell" | "tool_call");
        let key = || -> rusqlite::Result<_> {
            Ok((
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        };
        let hit = if call && !pending.is_empty() {
            pending.remove(&key()?)
        } else {
            None
        };
        if !result && seq >= before {
            continue;
        }
        let snippet = if let Some(text) = hit {
            text
        } else {
            let start = if query.is_empty() {
                0
            } else {
                let Some(i) = body.to_lowercase().find(&query) else {
                    continue;
                };
                body.floor_char_boundary(i.saturating_sub(60).min(body.len()))
            };
            body[start..].chars().take(180).collect::<String>()
        };
        if result {
            pending.insert(key()?, snippet);
            continue;
        }
        if hits.len() == PAGE {
            older = true;
            break;
        }
        hits.push(
            json!({"seq":seq,"kind":kind,"body":snippet,"sender":row.get::<_,Option<String>>(5)?}),
        );
    }
    let mut reply = json!({"older":older});
    reply["hits"] = Value::Array(hits);
    Ok(reply)
}
