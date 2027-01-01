use crate::{Connection, Result, Value, agents::rows, json};
use rusqlite::OptionalExtension;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

pub(crate) mod agy_usage;
pub(crate) mod dashboard;
pub(crate) mod revisions;
mod transcript;
pub(crate) use transcript::transcript;
pub(crate) mod analytics;
pub(crate) mod usage;

pub(crate) use usage::estimate_call;

pub(super) fn session_usage(db: &Connection, id: &str) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let model: String = tx.query_row("SELECT model FROM agents WHERE id=?", [id], |row| {
        row.get(0)
    })?;
    let rows = usage::Usage::default().rows(&tx, &[json!({"id":id,"model":model})], true, None)?;
    Ok(rows.expect("a forced usage refresh always returns rows"))
}

// Only native turn results can be unread. Look past silent completions and
// interrupted turns without scanning tool output or imported history.
pub(crate) fn notice(db: &Connection, agent: &str) -> Result<i64> {
    Ok(db
        .prepare_cached(
            "SELECT coalesce((SELECT CASE WHEN e.kind='error' THEN e.seq ELSE r.seq END
         FROM events e INDEXED BY completed_streams
         LEFT JOIN events r ON e.kind='end' AND r.seq=(SELECT max(seq) FROM events
             WHERE agent=?1 AND kind='assistant' AND seq<e.seq AND seq>json_extract(e.data,'$.seq')
               AND json_extract(data,'$.reply_phase') IS NOT 'progress' AND json_extract(data,'$.handoff') IS NULL)
         WHERE e.agent=?1 AND e.seq>(SELECT min(seq) FROM events WHERE agent=?1 AND kind='delivery')
           AND e.kind IN ('assistant','error','end') AND e.kind!='assistant'
           AND (e.kind='error' OR (json_extract(e.data,'$.state')='idle'
             AND r.seq>json_extract(e.data,'$.seq')
             AND (json_extract(r.data,'$.reply_phase')='reply' OR trim(r.body, char(9,10,13,32)) NOT IN ('','NO_REPLY'))))
         ORDER BY e.seq DESC LIMIT 1),0)",
        )?
        .query_row([agent], |r| r.get(0))?)
}

const OPEN_CHILD: &str = "a.source IS NULL AND a.state NOT IN ('killed','killing') AND
    (a.state='running' OR EXISTS(SELECT 1 FROM agent_panes p WHERE p.agent=a.id AND p.deadline IS NULL))";

pub fn sessions(db: &Connection, req: &Value) -> Result<Value> {
    let query = req["query"].as_str().unwrap_or("").trim();
    let (title, messages) = if req["messages_only"] == true {
        (None, Some(query))
    } else {
        (
            query.strip_prefix("title:"),
            query.strip_prefix("messages:"),
        )
    };
    let term = title.or(messages).unwrap_or(query).trim();
    let rank_titles = messages.is_none() && !term.is_empty();
    // Older clients expect the whole list. New pickers seek by the last visible
    // sort key so activity above the cursor doesn't shift the next page.
    let limit = req["limit"].as_i64().map(|n| n.clamp(1, 500));
    let after = &req["after"];
    let updated = after["updated"].as_i64().unwrap_or(i64::MAX);
    let id = after["id"].as_str().unwrap_or("");
    // Older pickers (including iOS) only echo updated and id. Recover the
    // cursor's title group in that case; new cursors survive a rename.
    let include_exact = rank_titles
        && match after["exact"].as_bool() {
            Some(exact) => exact,
            None if id.is_empty() => true,
            None => db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE id=? AND title=? COLLATE NOCASE)",
                (id, term),
                |r| r.get(0),
            )?,
        };
    let fetch = limit.map_or(-1, |n| n + 1);
    let mut args = rusqlite::named_params! {
        ":term": term, ":updated": updated, ":id": id, ":limit": fetch,
    }
    .to_vec();
    let parent = req["parent"].as_str();
    let grouped = parent.is_none() && req["grouped"] == true;
    let open;
    let scope = if parent.is_some() {
        args.push((":parent", &parent));
        if query.is_empty() {
            open = format!("a.parent=:parent AND {OPEN_CHILD}");
            &open
        } else {
            "a.parent=:parent AND a.source IS NULL"
        }
    } else if grouped && query.is_empty() {
        // Match `ply states`: imported history only joins the inbox once
        // it has had a Ply turn. Search still reaches archived conversations.
        "a.parent IS NULL AND (a.source IS NULL OR EXISTS(SELECT 1 FROM inbox WHERE agent=a.id))"
    } else if grouped || term.is_empty() {
        "a.parent IS NULL"
    } else {
        "(a.parent IS NULL OR a.source IS NOT NULL)"
    };
    let phrase = format!("\"{}\"", term.replace('"', "\"\""));
    let indexed = term.chars().nth(2).is_some() && !term.contains('\0');
    // Sparse searches are cheapest starting at the matching event IDs. For
    // common phrases that would read thousands of large messages just to
    // discard them after grouping. Probe the FTS index only, not the bodies.
    let broad = grouped
        && limit.is_some()
        && title.is_none()
        && indexed
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM search WHERE search MATCH ? LIMIT 1 OFFSET 1024)",
            [&phrase],
            |r| r.get::<_, bool>(0),
        )?;
    let mut sql = String::from("WITH ");
    let (seq, join, filter) = if term.is_empty() || title.is_some() {
        // Opening the picker uses by_parent in activity order, without
        // grouping the entire directory or reading message bodies.
        let filter = if term.is_empty() {
            ""
        } else {
            " AND instr(lower(a.title),lower(:term))>0"
        };
        ("NULL", "", filter)
    } else if broad {
        // Walk recent roots until the page fills. Unary + keeps SQLite from
        // doing a separate (agent,seq) seek for *every* hit for every root;
        // instead test membership while walking its activity index backwards.
        let seq = "(SELECT e.seq FROM events e INDEXED BY activity
            WHERE e.agent=a.id AND e.kind IN ('user','assistant','shell','tool_call','error')
            AND +e.seq IN (SELECT rowid FROM search WHERE search MATCH :phrase)
            AND ((e.kind='user' AND json_extract(e.data,'$.sender') IS NULL)
                OR (e.kind IN ('assistant','shell','tool_call') AND e.key GLOB 'i:*'))
            ORDER BY e.seq DESC LIMIT 1)";
        args.push((":phrase", &phrase));
        let filter = if messages.is_some() {
            " AND seq IS NOT NULL"
        } else {
            " AND (instr(lower(a.title),lower(:term))>0 OR seq IS NOT NULL)"
        };
        (seq, "", filter)
    } else {
        sql.push_str("hits AS (");
        if messages.is_none() {
            sql.push_str("SELECT a.id, NULL seq FROM agents a WHERE ");
            sql.push_str(scope);
            sql.push_str(" AND instr(lower(a.title),lower(:term))>0 UNION ALL ");
        }
        sql.push_str("SELECT e.agent id, max(e.seq) seq FROM events e ");
        if indexed {
            sql.push_str("JOIN search ON search.rowid=e.seq WHERE search MATCH :phrase");
            args.push((":phrase", &phrase));
        } else {
            sql.push_str("WHERE instr(lower(e.body),lower(:term))>0");
        }
        sql.push_str(" AND ((e.kind='user' AND json_extract(e.data,'$.sender') IS NULL) OR (e.kind IN ('assistant','shell','tool_call') AND e.key GLOB 'i:*')) GROUP BY e.agent), ");
        let join = if messages.is_some() {
            "JOIN hits m ON a.id=m.id"
        } else {
            sql.push_str(
                "matches AS MATERIALIZED (SELECT id,max(seq) seq FROM hits GROUP BY id), ",
            );
            "JOIN matches m ON a.id=m.id"
        };
        ("m.seq", join, "")
    };
    // Bound each group before merging: sorting every root by a title
    // expression would force broad searches to inspect every transcript.
    // After an exact hit, the remaining group starts at its newest row.
    let seek = " AND a.updated<=:updated AND (a.updated<:updated OR a.id>:id)";
    let order = " ORDER BY a.updated DESC,a.id LIMIT :limit";
    let others = if include_exact {
        sql.push_str(&format!(
            "exact_hits AS (SELECT a.*, {seq} seq, 1 exact FROM agents a INDEXED BY agent_title {join}
             WHERE {scope} AND a.title=:term COLLATE NOCASE{seek}{order}), "
        ));
        "other_hits"
    } else {
        "page"
    };
    sql.push_str(&format!(
        "{others} AS (SELECT a.*, {seq} seq, 0 exact FROM agents a {join} WHERE {scope}"
    ));
    if !include_exact {
        sql.push_str(seek);
    }
    if rank_titles {
        sql.push_str(" AND a.title<>:term COLLATE NOCASE");
    }
    sql.push_str(filter);
    sql.push_str(order);
    if include_exact {
        sql.push_str(
            "), page AS (SELECT * FROM exact_hits UNION ALL SELECT * FROM other_hits
             ORDER BY exact DESC,updated DESC,id LIMIT :limit",
        );
    }
    sql.push_str(
        ") SELECT a.id,a.title,a.cwd,a.state,a.updated,a.model,a.effort,a.resolved_effort,a.exact,
            h.target handoff,h.effort handoff_effort,h.seq handoff_seq,",
    );
    if req["steps"] != false {
        sql.push_str("(SELECT count(*) FROM events WHERE agent=a.id AND kind IN ('user','assistant','shell','tool_call','error')) steps,");
    }
    sql.push_str(
        "substr(e.body,max(1,instr(lower(e.body),lower(:term))-44),140) snippet
        FROM page a LEFT JOIN model_handoffs h ON h.agent=a.id
        LEFT JOIN events e ON e.seq=a.seq ORDER BY a.exact DESC,a.updated DESC,a.id",
    );
    let mut result = rows(db, &sql, args.as_slice())?;
    let items = result.as_array_mut().unwrap();
    for item in items.iter_mut() {
        item["exact"] = (item["exact"] == 1).into();
    }
    let mut next = Value::Null;
    if limit.is_some_and(|n| items.len() > n as usize) {
        items.pop();
        let last = items.last().unwrap();
        next = json!({"updated":last["updated"],"id":last["id"]});
        if rank_titles {
            next["exact"] = last["exact"].clone();
        }
    }
    if grouped || (parent.is_some() && limit.is_some()) {
        crate::states::session_labels(db, items);
    }
    if limit.is_some() || grouped {
        for item in items {
            item["notice"] = notice(db, item["id"].as_str().unwrap())?.into();
        }
    }
    Ok(
        json!({"query":query,"parent":parent,"grouped":grouped,"rows":result,"now":crate::now(),"after":after,"next":next}),
    )
}

const EVENT_FIELDS: &str = "SELECT seq,CASE WHEN kind='tool' THEN 'tool_result' ELSE kind END kind,body,
                CASE WHEN kind='user' THEN json_extract(data,'$.attachments') WHEN kind='media' THEN data END data,
                CASE WHEN kind='user' AND json_extract(data,'$.sender') IS NOT NULL THEN
                    CASE WHEN json_extract(data,'$.sender') LIKE 'job:%' THEN 'Job'
                         WHEN json_extract(data,'$.sender') LIKE 'schedule:%' THEN 'Schedule'
                         WHEN json_extract(data,'$.sender')='server' THEN 'Server'
                         WHEN json_extract(data,'$.sender')='cockpit' THEN 'PR Cockpit'
                         WHEN json_extract(data,'$.sender')='file-request' THEN 'File request'
                         ELSE coalesce((SELECT title FROM agents WHERE id=json_extract(events.data,'$.sender')), 'Agent')
                    END END sender,
                CASE WHEN kind='assistant' THEN json_array_length(data,'$.calls') END calls,
                CASE WHEN kind IN ('shell','tool_call') AND key IS NULL THEN time END tool_started,
                CASE WHEN kind='shell_end' THEN json_extract(data,'$.elapsed_ms')
                     WHEN kind='tool_result' THEN json_extract(data,'$.observed_tool_ms') END tool_ms,
                CASE WHEN kind IN ('shell','output','shell_end') THEN json_extract(data,'$.id')
                     WHEN kind IN ('tool_call','tool_result','tool') THEN json_extract(data,'$.toolCallId') END tool_id,
                CASE WHEN kind IN ('shell','output','shell_end') THEN json_extract(data,'$.index') END tool_index,time";

// Only a clean end confirms an answer. A tool-free response can still be
// followed by another model request when a steer or background result arrives.
const SUCCESSFUL_END: &str = "kind='end' AND json_extract(data,'$.state')='idle'
    AND NOT coalesce(json_extract(data,'$.stopped'),0)";

pub(crate) const PUBLIC_EVENT: &str = "CASE
    WHEN events.kind='assistant' AND events.key GLOB 'i:*'
         AND json_extract(events.data,'$.sessionUpdate')='agent_message_chunk'
         AND instr(events.body,'<stop/>')>0
         AND trim(replace(events.body,'<stop/>',''),char(10)||char(13))='' THEN 0
    WHEN events.kind='assistant' THEN json_extract(events.data,'$.handoff') IS NULL
    WHEN events.kind IN ('shell','output','shell_end') AND events.key IS NULL THEN
        (SELECT json_extract(a.data,'$.handoff') FROM events a
         WHERE a.agent=events.agent AND a.kind='assistant' AND a.seq<events.seq
         ORDER BY a.seq DESC LIMIT 1) IS NULL
    ELSE 1 END";

fn events(db: &Connection, id: &str, cursor: i64, older: bool) -> Result<Value> {
    let order = if older {
        "<? ORDER BY seq DESC LIMIT 101"
    } else {
        ">? ORDER BY seq LIMIT 200"
    };
    rows(
        db,
        &format!(
            "{EVENT_FIELDS},revision,folded,json_extract(data,'$.reply_phase') reply_phase,
             CASE WHEN (kind='assistant' AND key IS NULL) OR ({SUCCESSFUL_END}) THEN (
                 SELECT CASE WHEN b.kind='assistant' AND b.key IS NULL AND json_extract(b.data,'$.reply_phase') IS NULL THEN b.seq END FROM events b
                 WHERE b.agent=events.agent AND b.seq<events.seq AND b.kind IN ('assistant','error','end')
                 ORDER BY b.seq DESC LIMIT 1
             ) END previous_reply
             FROM desktop_events AS events WHERE agent=? AND (kind IN ('user','assistant','delta','shell','output','shell_end','error','end','tool_call','tool_result','media')
             OR (kind='tool' AND key GLOB 'i:*')) AND {PUBLIC_EVENT} AND seq{order}"
        ),
        (id, cursor),
    )
}

pub(crate) fn preview(db: &Connection, id: &str, req: &Value) -> Result<Value> {
    if req["windowed"] == true || req["after"].is_i64() || req["tool"].is_i64() {
        let mut page = transcript::page(db, id, req)?;
        page["more"] = page["older"].clone();
        if let Some(events) = page["events"].as_array_mut() {
            inline_media(events, &mut (64 * 1024));
        }
        return Ok(page);
    }
    let mut page = events(db, id, req["before"].as_i64().unwrap_or(i64::MAX), true)?;
    let rows = page.as_array_mut().unwrap();
    let more = rows.len() > 100;
    rows.truncate(100);
    rows.reverse();
    inline_media(rows, &mut (64 * 1024));
    Ok(json!({"events":page,"more":more}))
}

#[derive(Default)]
pub(crate) struct Client {
    usage: usage::Usage,
    usage_deferred: bool,
    pub panes: crate::panes::Capabilities,
}

// Only the sidebar needs a history sweep. Keep it independent of directory
// menus and usage rollups. Open panes also need a sort key, even if a pane is
// older than the history window, imported or a child in a split tab.
// The last human message and unread notice only change when a chat gets new events.
type Recent = (i64, Option<i64>, i64);
static RECENT: LazyLock<Mutex<HashMap<(String, String), Recent>>> = LazyLock::new(Default::default);

fn recent(db: &Connection, agent: &str) -> Result<Recent> {
    let head: i64 = db
        .prepare_cached("SELECT coalesce(max(seq),0) FROM events WHERE agent=?")?
        .query_row([agent], |r| r.get(0))?;
    // In-memory databases have no path to tell them apart.
    let key = db
        .path()
        .filter(|p| !p.is_empty())
        .map(|p| (p.to_owned(), agent.to_owned()));
    let last = key
        .as_ref()
        .and_then(|k| RECENT.lock().unwrap().get(k).copied())
        .filter(|r| r.0 <= head);
    if let Some(last) = last.filter(|r| r.0 == head) {
        return Ok(last);
    }
    let (from, before) = last.map_or((0, None), |r| (r.0, r.1));
    let sent = db
        .prepare_cached(
            "SELECT time FROM events INDEXED BY activity WHERE agent=? AND seq>?
                AND kind IN ('user','assistant','shell','tool_call','error') AND kind='user'
                AND json_extract(data,'$.sender') IS NULL ORDER BY seq DESC LIMIT 1",
        )?
        .query_row((agent, from), |r| r.get(0))
        .optional()?
        .or(before);
    let latest = (head, sent, notice(db, agent)?);
    if let Some(key) = key {
        RECENT.lock().unwrap().insert(key, latest);
    }
    Ok(latest)
}

fn sidebar_history(db: &Connection, opened: &str) -> Result<Value> {
    let mut history = rows(
        db,
        "WITH recent AS (SELECT id FROM agents WHERE parent IS NULL AND source IS NULL
            ORDER BY updated DESC LIMIT 500)
         SELECT a.id,a.title,a.state,a.cwd,a.created,a.updated,a.parent,a.source
         FROM agents a WHERE a.id IN (SELECT id FROM recent UNION SELECT key FROM json_each(?1))
         ORDER BY a.updated DESC,a.id",
        [opened],
    )?;
    // The background state observer only sees a bounded subset of these rows.
    for row in history.as_array_mut().unwrap() {
        let (_, sent, notice) = recent(db, row["id"].as_str().unwrap())?;
        row["sent"] = sent.into();
        row["notice"] = notice.into();
    }
    Ok(history)
}

pub fn snapshot(db: &Connection, req: &Value, client: &mut Client) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let mut reply = json!({"sessions":[],"events":{},"edits":{},"edit_head":{}});
    if let Some(after) = req["placement_after"].as_i64() {
        client.panes = crate::panes::Capabilities::from_request(req);
        reply["placements"] = client.panes.pending(&tx, after)?;
    }
    if let Some(version) = req["ping_version"].as_str() {
        // Inserts always increase the high-water mark. Otherwise rows can only
        // disappear or transition from unread to read.
        let current: String = tx.query_row(
            "SELECT printf('%d:%d:%d',max(id),count(*),sum(seen)) FROM ping_inbox",
            [],
            |r| r.get(0),
        )?;
        if version != current {
            reply["ping_version"] = current.into();
            reply["ping_inbox"] = rows(
                &tx,
                "SELECT p.id,p.agent,p.since,p.message,p.seen,substr(a.title,1,100) title FROM ping_inbox p JOIN agents a ON a.id=p.agent ORDER BY p.id DESC LIMIT 100",
                [],
            )?;
        }
    }
    if req["pings"] == true {
        let now = crate::now();
        reply["ping_head"] = tx
            .query_row("SELECT coalesce(max(id),0) FROM agent_pings", [], |r| {
                r.get::<_, i64>(0)
            })?
            .into();
        reply["pings"] = rows(
            &tx,
            "SELECT id,agent,?1-since age,message FROM active_pings WHERE since>=?1-7200000 ORDER BY since DESC LIMIT 80",
            [now],
        )?;
    }
    if req["read_baseline"] == true {
        reply["read_baseline"] = tx
            .query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| {
                r.get::<_, i64>(0)
            })?
            .into();
    }
    let opened = &req["opened"];
    let ids = serde_json::to_string(opened)?;
    let history = req["sidebar_history"] == true;
    if history {
        reply["sidebar_history"] = sidebar_history(&tx, &ids)?;
    }
    // Older daemons only understand `directory`; avoid that expensive fallback
    // when the sidebar was the only reason for asking for a directory.
    let directory = req["directory"] == true && !(history && req["history_only"] == true);
    if req["live_activity"] == true {
        reply["live_activity"] = crate::daemon::activity::snapshot(&tx, opened, &ids)?;
    }
    if req["file_requests"] == true {
        reply["file_requests"] = crate::file_requests::open(&tx, &ids)?;
    }
    // Only aggregate requested parents; never fetch child transcripts.
    if req["children"].is_array() {
        // An empty map distinguishes zero children from a legacy daemon.
        reply["children"] = json!({});
    }
    if let Some(parents) = req["children"].as_array().filter(|ids| !ids.is_empty()) {
        let mut stmt = tx.prepare_cached(&format!(
            "SELECT parent,count(*),json_group_array(id) FILTER (WHERE state='running')
             FROM agents a WHERE parent IN (SELECT value FROM json_each(?)) AND {OPEN_CHILD}
             GROUP BY parent"
        ))?;
        let mut groups = stmt.query([serde_json::to_string(parents)?])?;
        while let Some(group) = groups.next()? {
            let parent = group.get_ref(0)?.as_str()?;
            let count: i64 = group.get(1)?;
            let running: Value = serde_json::from_str(group.get_ref(2)?.as_str()?)?;
            reply["children"][parent] = json!({"count":count,"running":running});
        }
    }
    // Keep every open pane live, but only fold historical usage for directory
    // entries the current menu can show. Legacy clients request all entries.
    let children_only = req["directory_children"] == true;
    let parent = req["directory_parent"].as_str();
    reply["sessions"] = rows(
        &tx,
        &format!("SELECT a.id,a.title,a.state,a.model,a.effort,a.resolved_effort,a.parent,a.cwd,a.updated,
            h.target handoff,h.effort handoff_effort,h.seq handoff_seq,
            (SELECT title FROM agents WHERE id=a.parent) parent_title,
            CASE WHEN a.state='idle' THEN coalesce((SELECT min(next) FROM automations WHERE target=a.id AND enabled=1 AND next IS NOT NULL),
                CASE WHEN NOT ({}) THEN 0 END) END next_check,
            CASE WHEN h.seq IS NOT NULL THEN a.updated WHEN a.state='running' THEN coalesce(d.time,a.updated) END started,
            CASE WHEN a.state='running' THEN coalesce((
                SELECT CASE
                    WHEN e.kind IN ('shell','output','shell_end','tool_call') THEN 'Running tool'
                    WHEN e.kind IN ('delta','media') THEN 'Generating'
                    WHEN e.kind IN ('delivery','session','tool','tool_result') THEN 'Thinking'
                    WHEN e.kind='background' THEN 'Background tool'
                    WHEN e.kind='activity' AND json_extract(e.data,'$.retryAt') IS NOT NULL THEN
                        CASE WHEN json_extract(e.data,'$.retryAt')>?3
                            THEN printf('%s · retrying in %ds', e.body, (json_extract(e.data,'$.retryAt')-?3+999)/1000)
                            ELSE 'Retrying' END
                    WHEN e.kind='activity' AND json_extract(e.data,'$.sessionUpdate')='tool_call_update' THEN 'Running tool'
                    ELSE 'Working' END
                FROM events e WHERE e.agent=a.id AND e.seq>=d.seq AND e.kind!='user'
                    AND (e.kind!='activity' OR json_extract(e.data,'$.sessionUpdate') IS NOT 'usage_update')
                ORDER BY e.seq DESC LIMIT 1
            ),'Thinking')
            WHEN EXISTS(SELECT 1 FROM inbox WHERE agent=a.id AND state='pending') THEN 'Queued'
            END activity
         FROM agents a LEFT JOIN model_handoffs h ON h.agent=a.id
         LEFT JOIN events d ON d.seq=CASE WHEN a.state='running' THEN (
             SELECT t.seq FROM inbox i CROSS JOIN events t
             WHERE i.agent=a.id AND i.state='running'
                 AND t.agent=i.agent AND t.kind='delivery' AND t.seq>i.seq AND json_extract(t.data,'$.seq')=i.seq
             ORDER BY t.seq LIMIT 1
         ) END
         WHERE a.id IN (SELECT key FROM json_each(?1) UNION SELECT id FROM agents
             WHERE ?2 AND source IS NULL AND (NOT ?4 OR (parent IS NOT NULL AND (?5 IS NULL OR parent=?5))))
         ORDER BY a.updated DESC", crate::runtime::EVENT_WAKE),
        (&ids, directory, crate::now(), children_only, parent),
    )?;
    for row in reply["sessions"].as_array_mut().unwrap() {
        if let Some(seq) = row["handoff_seq"].as_i64()
            && crate::daemon::handoff::warm_handoff(row["id"].as_str().unwrap(), seq)
        {
            row["activity"] = "Compacting from warm cache".into();
        }
    }
    if directory {
        reply["crons"] = crate::schedule::list(&tx, None)?;
    }
    let mut refresh_usage = directory;
    for (id, cursor) in opened.as_object().ok_or("expected open sessions")? {
        let cursor = cursor.as_i64().ok_or("invalid cursor")?;
        let head = revisions::head(&tx, id)?;
        reply["edit_head"][id] = head.into();
        if let Some(after) = req["edit_after"][id].as_i64().filter(|n| *n < head) {
            reply["edits"][id] = revisions::changes(&tx, id, after)?;
        }
        let mut pending=tx.prepare_cached("SELECT substr(m.body,1,160),q.state,q.seq,m.body<>'' FROM inbox q JOIN events m ON m.seq=q.seq
            WHERE q.agent=? AND q.state IN ('pending','held') AND json_extract(m.data,'$.sender') IS NULL ORDER BY q.seq")?;
        let draining = crate::daemon::draining();
        let mut queue = pending.query([id])?;
        while let Some(row) = queue.next()? {
            let text = row.get_ref(0)?.as_str()?;
            let label = if row.get_ref(1)?.as_str()? == "held" {
                "Paused"
            } else if draining {
                "Updating server"
            } else {
                "Queued"
            };
            let text = if text.trim().is_empty() {
                "Attachment"
            } else {
                text.trim()
            };
            let line = Value::String(format!("{label} · {}", text.replace(['\n', '\r'], " ")));
            let seq = if row.get::<_, bool>(3)? {
                Value::from(row.get::<_, i64>(2)?)
            } else {
                Value::Null
            };
            for (field, value) in [("queued", line), ("queue_seqs", seq)] {
                if let Some(lines) = reply[field][id].as_array_mut() {
                    lines.push(value);
                } else {
                    reply[field][id] = Value::Array(vec![value]);
                }
            }
        }
        let events = if cursor == 0 && req["windowed"] == true {
            let mut page = transcript::page(&tx, id, &Value::Null)?;
            reply["older"][id] = page["older"].take();
            reply["head"][id] = page["head"].take();
            if req["tool_previews"] == true
                && let Some(events) = page["events"].as_array_mut()
            {
                transcript::clip(events);
            }
            page["events"].take()
        } else {
            events(&tx, id, cursor, false)?
        };
        if let Some(batch) = events.as_array().filter(|v| !v.is_empty()) {
            if !refresh_usage && (cursor == 0 || batch.iter().any(|e| e["kind"] == "assistant")) {
                refresh_usage = true;
            }
            reply["events"][id] = events;
        }
    }
    // Restoring panes only needs recent transcript windows. The first usage
    // rollup reads historical replies, so let it run on the next live poll.
    // Remember skipped refreshes even if that poll has no new events.
    if req["defer_usage"] == true {
        client.usage_deferred = true;
    } else if req["usage"] != false
        && let Some(rows) = client.usage.rows(
            &tx,
            reply["sessions"].as_array().unwrap(),
            refresh_usage || client.usage_deferred,
            Some(&ids),
        )?
    {
        client.usage_deferred = false;
        reply["usage"] = rows;
    }
    tx.commit()?;
    if let Some(visible) = req["indicators"].as_array() {
        let mut visible = visible.clone();
        if req["mobile_children"] == true {
            for group in reply["children"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
            {
                visible.extend(group["running"].as_array().into_iter().flatten().cloned());
            }
        }
        reply["indicators"] = crate::states::indicators(opened, &visible);
    }
    // Avoid a second SSH handshake for small SVGs without front-loading large previews.
    let mut budget = 64 * 1024;
    for batch in reply["events"].as_object_mut().unwrap().values_mut() {
        inline_media(batch.as_array_mut().unwrap(), &mut budget);
    }
    Ok(reply)
}

fn inline_media(events: &mut [Value], budget: &mut usize) {
    for e in events {
        if e["kind"] == "assistant" && e["reply_phase"] == "reply" {
            if let Some(body) = e["body"].as_str() {
                let answer = crate::runtime::reply::saved_reply(body);
                if answer.len() != body.len() {
                    e["body"] = answer.into();
                }
            }
        } else if e["kind"] == "media" {
            if let Some(rows) = e["data"].get_mut("table").and_then(Value::as_array_mut) {
                for cell in rows
                    .iter_mut()
                    .filter_map(Value::as_array_mut)
                    .flatten()
                    .filter(|v| v.is_object())
                {
                    crate::media::prepare_image(cell, budget);
                }
            } else {
                crate::media::prepare_image(&mut e["data"], budget);
            }
        } else if e["kind"] == "user"
            && let Some(files) = e["data"].as_array_mut()
        {
            for item in files {
                crate::media::prepare_image(item, budget);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Client, Connection, Value, json, notice, snapshot};

    #[test]
    fn sidebar_history_is_opt_in_and_sorted_by_human_messages_not_replies() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated,parent) VALUES
            ('a','','','','',1,21,NULL),('b','','','','',3,10,NULL),('child','','','','',4,22,'a');
            INSERT INTO events(agent,kind,body,time,data) VALUES
            ('a','user','First',1,NULL),('a','user','Latest',5,NULL),
            ('a','delivery','',6,'{"seq":2}'),('a','assistant','Done',19,NULL),
            ('a','end','',20,'{"state":"idle","seq":2}'),
            ('a','user','IPC',21,'{"sender":"child"}');"#,
        )
        .unwrap();
        let mut client = Client::default();
        let mut req = json!({"opened":{}});
        let normal = snapshot(&db, &req, &mut client).unwrap();
        assert!(normal.get("sidebar_history").is_none());
        req["directory"] = true.into();
        req["sidebar_history"] = true.into();
        req["history_only"] = true.into();
        let page = snapshot(&db, &req, &mut client).unwrap();
        assert!(page.get("crons").is_none());
        assert_eq!(page["sessions"], json!([]));
        let history = &page["sidebar_history"];
        assert_eq!(history.as_array().unwrap().len(), 2);
        assert_eq!(history[0]["sent"], 5);
        assert_eq!(history[0]["notice"], 4);
        assert!(history[1]["sent"].is_null());
        assert_eq!(history[1]["created"], 3);

        req["history_only"] = false.into();
        req["directory_children"] = true.into();
        let menu = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(menu["sidebar_history"], *history);
        assert_eq!(menu["sessions"][0]["id"], "child");
        assert!(menu["crons"].is_array());
    }

    #[test]
    fn tool_previews_clip_long_commands_and_expanding_returns_the_whole_input() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch("INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1)")
            .unwrap();
        let long = "å".repeat(2000);
        let linked = format!("{long} https://example.com");
        for (i, body) in [long.as_str(), linked.as_str(), "ls"].iter().enumerate() {
            db.execute(
                "INSERT INTO events(agent,kind,body,time,data) VALUES('a','shell',?1,1,json_object('id','c','index',?2))",
                (body, i as i64),
            )
            .unwrap();
        }
        let read = |req| super::transcript(&db, &req).unwrap();
        let page = read(json!({"agent":"a","tool_previews":true}));
        let events = page["events"].as_array().unwrap();
        assert!(events[0]["body"].as_str().unwrap().len() <= 200);
        assert_eq!(events[0]["clipped"], true);
        assert_eq!(events[1]["body"], linked);
        assert_eq!(events[2]["body"], "ls");
        assert!(events[2]["clipped"].is_null());
        let whole = read(json!({"agent":"a"}));
        assert_eq!(whole["events"][0]["body"], long);
        let tool = read(json!({"agent":"a","tool":events[0]["seq"]}));
        assert_eq!(tool["input"], long);
    }

    #[test]
    fn dense_pages_reach_messages_hidden_behind_many_tool_calls() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
             WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<1999)
             INSERT INTO events(agent,kind,body,time) SELECT 'a',iif(i%40=0,'user','shell'),'x',1 FROM n;",
        )
        .unwrap();
        let users = |req| {
            let page = super::transcript(&db, &req).unwrap();
            assert_eq!(page["older"], true);
            let events = page["events"].as_array().unwrap();
            events.iter().filter(|e| e["kind"] == "user").count()
        };
        assert!(users(json!({"agent":"a"})) <= 3);
        assert_eq!(users(json!({"agent":"a","dense":true})), 30);
        assert_eq!(users(json!({"agent":"a","after":5,"dense":true})), 30);
    }

    #[test]
    fn sidebar_history_follows_new_events_after_a_cached_read() {
        let path = std::env::temp_dir().join(format!("ply-sidebar-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
             INSERT INTO events(agent,kind,body,time) VALUES('a','user','First',1);",
        )
        .unwrap();
        let read = || {
            let page = super::sidebar_history(&db, "{}").unwrap();
            (page[0]["sent"].clone(), page[0]["notice"].clone())
        };
        assert_eq!(read(), (json!(1), json!(0)));
        db.execute_batch(
            r#"INSERT INTO events(agent,kind,body,time,data) VALUES
             ('a','delivery','',2,'{"seq":1}'),('a','assistant','Done',3,NULL),
             ('a','end','',4,'{"state":"idle","seq":1}');"#,
        )
        .unwrap();
        assert_eq!(read(), (json!(1), json!(3)));
        db.execute_batch("INSERT INTO events(agent,kind,body,time) VALUES('a','user','Next',5)")
            .unwrap();
        assert_eq!(read(), (json!(5), json!(3)));
        assert_eq!(read(), (json!(5), json!(3)));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn sidebar_window_is_bounded_but_includes_older_open_panes() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<502)
             INSERT INTO agents(id,title,cwd,model,effort,created,updated)
             SELECT i,'','','','',i,i FROM n;",
        )
        .unwrap();
        let page = super::sidebar_history(&db, r#"{"1":0}"#).unwrap();
        let rows = page.as_array().unwrap();
        assert_eq!(rows.len(), 501);
        assert_eq!(rows.last().unwrap()["id"], "1");
        assert!(!rows.iter().any(|r| r["id"] == "2"));
    }

    #[test]
    fn final_answer_requires_a_clean_end_in_live_and_windowed_history() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
        INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','assistant','Checking',1,'{"calls":[{}]}'),
         ('a','assistant','First attempt',2,'{"calls":[]}'),
         ('a','user','More work',3,'{"sender":"job:1"}'),
         ('a','assistant','Answer',4,NULL);"#).unwrap();
        let req = json!({"agent":"a"});
        let page = || super::transcript(&db, &req).unwrap()["events"].take();
        assert!(page()[3]["reply_phase"].is_null());
        db.execute_batch(
            r#"INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','end','',5,'{"state":"idle","stopped":false}'),
         ('a','assistant','Stopped',6,NULL),
         ('a','end','',7,'{"state":"idle","stopped":true}'),
         ('a','assistant','Interrupted',8,NULL),
         ('a','end','',9,'{"state":"interrupted"}'),
         ('a','assistant','Failed',10,NULL),
         ('a','error','Failure',11,NULL);"#,
        )
        .unwrap();
        let live = super::events(&db, "a", 3, false).unwrap();
        assert_eq!(live[0]["kind"], "assistant");
        assert_eq!(live[0]["previous_reply"], 2);
        assert_eq!(live[0]["time"], 4);
        assert_eq!(live[1]["kind"], "end");
        assert_eq!(live[1]["previous_reply"], 4);
        assert!(
            live.as_array().unwrap()[2..]
                .iter()
                .all(|e| e["previous_reply"].is_null())
        );
        let history = page();
        assert_eq!(history[0]["reply_phase"], "progress");
        assert_eq!(history[1]["reply_phase"], "progress");
        assert_eq!(history[3]["reply_phase"], "final");
        assert_eq!(history[3]["time"], live[0]["time"]);
        assert!(
            history.as_array().unwrap()[4..]
                .iter()
                .all(|e| e["reply_phase"].is_null())
        );
        let before = super::transcript(&db, &json!({"agent":"a","before":5})).unwrap();
        assert_eq!(before["events"][3]["reply_phase"], "final");
    }

    #[test]
    fn mixed_stream_and_reply_phases_survive_reopening() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
        INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','user','Start',1,NULL),('a','delivery','',1,'{"seq":1}'),
         ('a','delta','Checking',1,'{"reply_phase":"progress"}'),
         ('a','delta','On',1,'{"reply_phase":"reply"}'),
         ('a','delta','line',1,'{"reply_phase":"reply"}'),
         ('a','delta','Testing',1,'{"reply_phase":"progress"}');
        INSERT INTO inbox VALUES(1,'a','queue','running');"#).unwrap();
        let page = || super::transcript(&db, &json!({"agent":"a"})).unwrap()["events"].take();
        let stream = page();
        assert_eq!(stream[1]["body"], "Checking");
        assert_eq!(stream[2]["body"], "Online");
        assert_eq!(stream[2]["reply_phase"], "reply");
        assert_eq!(stream[3]["body"], "Testing");
        db.execute_batch(
            r#"INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','assistant','Online',1,'{"reply_phase":"reply","calls":[{}]}'),
         ('a','assistant','Testing',1,'{"reply_phase":"progress"}'),
         ('a','end','',1,'{"state":"idle","seq":1}');"#,
        )
        .unwrap();
        let live = super::events(&db, "a", 6, false).unwrap();
        assert_eq!(live[0]["reply_phase"], "reply");
        assert!(live[1]["previous_reply"].is_null());
        assert_eq!(page()[1]["reply_phase"], "reply");
        assert_eq!(page()[2]["reply_phase"], "progress");
        assert_eq!(notice(&db, "a").unwrap(), 7);
    }

    #[test]
    fn broad_session_search_matches_sparse_path_across_pages() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated,parent) VALUES
            ('a','','','','',1,5,NULL),('b','NEEDLE','','','',1,2,NULL),
            ('c','','','','',1,3,NULL),('child','needle','','','',1,8,'a'),
            ('d','Needle','','','',1,2,NULL),('e','Needlework','','','',1,5,NULL),
            ('excluded','','','','',1,9,NULL);
            INSERT INTO events(agent,kind,body,time,key,data) VALUES
            ('a','user','needle old',1,NULL,NULL),('a','user','needle latest',2,NULL,NULL),
            ('a','user','needle hidden',3,NULL,'{"sender":"server"}'),
            ('excluded','assistant','needle native',1,NULL,NULL),
            ('d','user','needle too',1,NULL,NULL),
            ('c','assistant','needle imported',1,'i:1',NULL);"#,
        )
        .unwrap();
        let pages = |query: &str, limit: usize| {
            let mut req = json!({"query":query,"limit":limit,"grouped":true});
            let mut rows = vec![];
            loop {
                let mut page = super::sessions(&db, &req).unwrap();
                rows.append(page["rows"].as_array_mut().unwrap());
                if page["next"].is_null() {
                    return rows;
                }
                assert!(rows.len() < 5);
                req["after"] = page["next"].take();
            }
        };
        let all = pages("needle", 1);
        assert_eq!(
            all.iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["b", "d", "a", "e", "c"]
        );
        assert_eq!(all[0]["exact"], true);
        assert_eq!(all[1]["exact"], true);
        assert_eq!(all[1]["snippet"], "needle too");
        assert_eq!(all[2]["exact"], false);
        assert_eq!(all[2]["snippet"], "needle latest");
        assert_eq!(all[4]["snippet"], "needle imported");
        let messages = pages("messages: needle", 2);
        assert_eq!(
            messages
                .iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["a", "c", "d"]
        );
        assert!(messages.iter().all(|r| r["exact"] == false));
        assert_eq!(pages("messages:NE", 1), messages);
        let wire = super::sessions(
            &db,
            &json!({"query":"needle","messages_only":true,"limit":100,"grouped":true}),
        )
        .unwrap();
        assert_eq!(wire["rows"], json!(messages));
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1030)
            INSERT INTO events(agent,kind,body,time) SELECT 'child','user','needle',i FROM n;",
        )
        .unwrap();
        for limit in [1, 2, 3] {
            assert_eq!(pages("needle", limit), all);
            assert_eq!(pages("messages:needle", limit), messages);
        }
    }

    #[test]
    fn directory_scope_keeps_open_chats_and_matching_child_totals() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO agents(id,title,cwd,model,effort,created,updated,parent) VALUES
            ('open','','','','',1,5,NULL),('other','','','','',1,4,NULL),
            ('child','','','','',1,3,'open'),('sibling','','','','',1,2,'other'),
            ('nested','','','','',1,1,'child');",
        )
        .unwrap();
        let mut client = Client::default();
        let mut req = json!({"opened":{"open":0},"directory":true,"directory_children":true,"directory_parent":"open"});
        for expected in [
            vec!["open", "child"],
            vec!["open", "child", "sibling", "nested"],
            vec!["open", "other", "child", "sibling", "nested"],
        ] {
            let data = snapshot(&db, &req, &mut client).unwrap();
            for (field, key) in [("sessions", "id"), ("usage", "agent")] {
                let ids = data[field]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r[key].as_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(ids, expected);
            }
            if req["directory_parent"].take().is_null() {
                req.as_object_mut().unwrap().remove("directory_children");
            }
        }
    }

    #[test]
    fn pane_spend_includes_hidden_descendants_and_refreshes_without_parent_events() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated,parent,state) VALUES
          ('a','','','astra','',1,1,NULL,'idle'),('b','','','astra','',1,2,'a','idle'),
          ('c','','','astra','',1,3,'b','killed'),('d','','','astra','',1,4,NULL,'idle');
          INSERT INTO events(agent,kind,body,time,data) VALUES
          ('a','assistant','',1,'{"usage":{"usd":1,"input":24}}'),
          ('b','assistant','',2,'{"usage":{"usd":2,"input":50}}'),
          ('c','assistant','',3,'{"usage":{"usd":4,"input":100}}'),
          ('d','assistant','',4,'{"usage":{"usd":8}}');"#,
        )
        .unwrap();
        let mut client = Client::default();
        let req = json!({"opened":{"a":4,"b":4}});
        let page = snapshot(&db, &req, &mut client).unwrap();
        let row = |page: &Value, id: &str| {
            page["usage"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["agent"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(row(&page, "a")["tokens"], 24);
        assert_eq!(row(&page, "a")["usd"], 1.);
        assert_eq!(row(&page, "a")["subagents"]["priced_usd"], 6.);
        assert_eq!(row(&page, "b")["subagents"]["priced_usd"], 4.);
        assert!(
            snapshot(&db, &req, &mut client)
                .unwrap()
                .get("usage")
                .is_none()
        );
        db.execute_batch(
            r#"INSERT INTO events(agent,kind,body,time,data) VALUES
          ('c','assistant','',5,'{"usage":{"usd":3}}'),('c','assistant','',6,'{}');"#,
        )
        .unwrap();
        let next = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(row(&next, "a")["subagents"]["priced_usd"], 9.);
        assert_eq!(row(&next, "a")["subagents"]["unpriced_calls"], 1);
        db.execute("UPDATE agents SET parent=NULL WHERE id='b'", [])
            .unwrap();
        let promoted = snapshot(&db, &req, &mut client).unwrap();
        assert!(row(&promoted, "a").get("subagents").is_none());
    }

    #[test]
    fn private_spend_survives_silent_cleanup_and_split_polls() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','neon','',1,1);
        INSERT INTO events(agent,kind,body,time,data) VALUES
          ('a','usage','',1,'{"model":"neon","context_used":311603,"agy_turn_ms":2,"input":1243455,"usd":1}');"#).unwrap();
        let mut client = Client::default();
        let req = json!({"opened":{"a":0}});
        let initial = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(initial["usage"][0]["tokens"], 311603);
        db.execute_batch(
            r#"INSERT INTO events(agent,kind,body,time,data) VALUES
          ('a','assistant','ok',2,'{"usage":{"usd":1,"context_used":311603,"agy_turn_ms":2}}'),
          ('a','end','',3,'{}'),
          ('a','usage','',4,'{"agy_turn_ms":1,"usd":0.41,"context_used":135187}'),
          ('a','usage','',5,'{"handoff":-3,"usd":0.10,"context_used":135200,"agy_turn_ms":1}');"#,
        )
        .unwrap();
        let next = snapshot(&db, &json!({"opened":{"a":3}}), &mut client).unwrap();
        assert_eq!(next["usage"][0]["tokens"], 311603);
        assert!((next["usage"][0]["priced_usd"].as_f64().unwrap() - 1.51).abs() < 1e-8);
    }

    #[test]
    fn unpriced_chats_never_delay_messages_and_connections_share_totals() {
        let path = std::env::temp_dir().join(format!("ply-usage-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
             INSERT INTO agents(id,title,cwd,model,effort,created,updated,parent) VALUES('b','','','','',1,1,'a');
             INSERT INTO events(agent,kind,body,time,data) VALUES
             ('a','assistant','First',1,'{"usage":{"input":10,"usd":1}}'),
             ('b','assistant','Child',1,'{"usage":{"input":5,"usd":2}}');"#,
        )
        .unwrap();
        let req = json!({"opened":{"a":0}});
        let mut client = Client::default();
        let first = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(first["events"]["a"][0]["body"], "First");
        assert!(first.get("usage").is_none());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let usage = loop {
            let next = snapshot(&db, &json!({"opened":{"a":9}}), &mut client).unwrap();
            if let Some(usage) = next.get("usage") {
                break usage.clone();
            }
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(usage[0]["input"], 10);
        assert_eq!(usage[0]["subagents"]["priced_usd"], 2.);
        db.execute_batch(
            r#"INSERT INTO events(agent,kind,body,time,data) VALUES
             ('a','assistant','Second',2,'{"usage":{"input":3,"usd":1}}');"#,
        )
        .unwrap();
        // A new connection starts from the shared totals and only adds what is new.
        let other = snapshot(&db, &req, &mut Client::default()).unwrap();
        assert_eq!(other["usage"][0]["input"], 13);
        assert_eq!(other["usage"][0]["priced_usd"], 2.);
        let same = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(same["usage"][0]["input"], 13);
    }

    #[test]
    fn restore_defers_usage_without_losing_replies_or_totals() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
        INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','assistant','First',1,'{"usage":{"input":10}}');"#).unwrap();
        let mut client = Client::default();
        let mut req = json!({"opened":{"a":0},"windowed":true,"defer_usage":true});
        let page = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(page["events"]["a"][0]["body"], "First");
        assert!(page.get("usage").is_none());
        req["opened"] = page["head"].clone();
        req.as_object_mut().unwrap().remove("defer_usage");
        let next = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(next["events"], json!({}));
        assert_eq!(next["usage"][0]["input"], 10);
        db.execute_batch(
            r#"INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','assistant','Second',2,'{"usage":{"input":3}}');"#,
        )
        .unwrap();
        req["defer_usage"] = true.into();
        let second = snapshot(&db, &req, &mut client).unwrap();
        assert_eq!(second["events"]["a"][0]["body"], "Second");
        assert!(second.get("usage").is_none());
        req["opened"]["a"] = second["events"]["a"][0]["seq"].clone();
        req["defer_usage"] = false.into();
        assert_eq!(
            snapshot(&db, &req, &mut client).unwrap()["usage"][0]["input"],
            13
        );
        assert!(
            snapshot(&db, &req, &mut client)
                .unwrap()
                .get("usage")
                .is_none()
        );
    }

    #[test]
    fn tab_polls_skip_usage_without_deferring_it_and_lists_skip_steps() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
        INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','assistant','First',1,'{"usage":{"input":10}}');"#).unwrap();
        let mut client = Client::default();
        let poll = json!({"opened":{"a":i64::MAX},"usage":false});
        let page = snapshot(&db, &poll, &mut client).unwrap();
        assert_eq!(page["sessions"][0]["id"], "a");
        assert!(page.get("usage").is_none());
        assert!(!client.usage_deferred);
        let chat = json!({"opened":{"a":0}});
        assert_eq!(
            snapshot(&db, &chat, &mut client).unwrap()["usage"][0]["input"],
            10
        );
        let list = |extra: Value| {
            let mut req = json!({"grouped":true,"limit":50});
            req.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            super::sessions(&db, &req).unwrap()["rows"][0].clone()
        };
        assert_eq!(list(json!({}))["steps"], 1);
        let lean = list(json!({"steps":false}));
        assert_eq!(lean["id"], "a");
        assert!(lean.get("steps").is_none());
    }

    #[test]
    fn only_visible_turn_results_advance_notices() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(r#"INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','','','','',1,1);
        INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','assistant','Imported',1,NULL),('a','error','Imported error',1,NULL);"#).unwrap();
        assert_eq!(notice(&db, "a").unwrap(), 0);
        db.execute_batch(r#"INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','delivery','',1,'{"seq":2}'),('a','assistant','Done',1,NULL),('a','end','',1,'{"state":"idle","seq":2}');"#).unwrap();
        assert_eq!(notice(&db, "a").unwrap(), 4);
        db.execute_batch(r#"INSERT INTO events(agent,kind,body,time,data) VALUES
         ('a','assistant',' NO_REPLY ',1,NULL),('a','end','',1,'{"state":"idle","seq":5}'),
         ('a','assistant','',1,NULL),('a','end','',1,'{"state":"idle","seq":7}'),
         ('a','assistant','Tool',1,NULL),('a','end','Stopped',1,'{"state":"interrupted","seq":9}');"#).unwrap();
        assert_eq!(notice(&db, "a").unwrap(), 4);
        db.execute_batch(
            "INSERT INTO events(agent,kind,body,time) VALUES('a','error','Failed',1);",
        )
        .unwrap();
        assert_eq!(notice(&db, "a").unwrap(), 12);
    }
}
