use crate::{Connection, Result, Value, agents::rows, json};

pub fn snapshot(db: &Connection, req: &Value) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let mut reply = json!({"sessions":[],"events":{}});
    let directory = req["directory"].as_bool() == Some(true);
    let opened = &req["opened"];
    let ids = serde_json::to_string(opened)?;
    reply["sessions"] = rows(
        &tx,
        "SELECT a.id,a.title,a.state,a.model,a.effort,a.parent,a.cwd,a.updated,
            CASE WHEN a.state='running' THEN coalesce(d.time,a.updated) END started,
            CASE WHEN a.state='running' THEN coalesce((
                SELECT CASE
                    WHEN e.kind IN ('shell','output','tool_call') THEN 'Running tool'
                    WHEN e.kind IN ('delta','media') THEN 'Generating'
                    WHEN e.kind IN ('delivery','session','tool','tool_result') THEN 'Thinking'
                    WHEN e.kind='activity' AND json_extract(e.data,'$.sessionUpdate')='tool_call_update' THEN 'Running tool'
                    ELSE 'Working' END
                FROM events e WHERE e.agent=a.id AND e.seq>=d.seq AND e.kind!='user'
                    AND (e.kind!='activity' OR json_extract(e.data,'$.sessionUpdate') IS NOT 'usage_update')
                ORDER BY e.seq DESC LIMIT 1
            ),'Thinking')
            WHEN EXISTS(SELECT 1 FROM inbox WHERE agent=a.id AND state='pending') THEN 'Queued'
            END activity
         FROM agents a
         LEFT JOIN events d ON d.seq=CASE WHEN a.state='running' THEN (
             SELECT t.seq FROM inbox i CROSS JOIN events t
             WHERE i.agent=a.id AND i.state='running'
                 AND t.agent=i.agent AND t.kind='delivery' AND t.seq>i.seq AND json_extract(t.data,'$.seq')=i.seq
             ORDER BY t.seq LIMIT 1
         ) END
         WHERE a.id IN (SELECT key FROM json_each(?1) UNION SELECT id FROM agents WHERE ?2 AND source IS NULL)
         ORDER BY a.updated DESC",
        (&ids, directory),
    )?;
    if directory {
        reply["crons"] = crate::schedule::list(&tx, None)?;
    }
    let mut refresh_usage = directory;
    for (id, cursor) in opened.as_object().ok_or("expected open sessions")? {
        let cursor = cursor.as_i64().ok_or("invalid cursor")?;
        let events = rows(
            &tx,
            "SELECT seq,kind,body,
                CASE WHEN kind='user' THEN json_extract(data,'$.attachments') WHEN kind='media' THEN data END data,
                CASE WHEN kind='assistant' THEN json_array_length(data,'$.calls') END calls,
                CASE WHEN kind IN ('shell','output') THEN json_extract(data,'$.id')
                     WHEN kind IN ('tool_call','tool_result') THEN json_extract(data,'$.toolCallId') END tool_id,
                CASE WHEN kind IN ('shell','output') THEN json_extract(data,'$.index') END tool_index
             FROM events WHERE agent=? AND seq>? AND kind IN ('user','assistant','delta','shell','output','error','end','tool_call','tool_result','media')
             ORDER BY seq LIMIT 200",
            (id, cursor),
        )?;
        if let Some(batch) = events.as_array().filter(|v| !v.is_empty()) {
            if !refresh_usage && (cursor == 0 || batch.iter().any(|e| e["kind"] == "assistant")) {
                refresh_usage = true;
            }
            reply["events"][id] = events;
        }
    }
    if refresh_usage {
        reply["usage"]=rows(&tx,"WITH calls AS (
            SELECT agent,seq,json_extract(data,'$.native.usage.cost.total') cost,
            json_extract(data,'$.usage.input') tokens,
            (SELECT json_extract(u.data,'$.sender') FROM events d JOIN events u ON u.seq=json_extract(d.data,'$.seq') WHERE d.agent=e.agent AND d.kind='delivery' AND d.seq<e.seq ORDER BY d.seq DESC LIMIT 1) sender
            FROM events e WHERE kind='assistant' AND agent IN (SELECT id FROM agents WHERE source IS NULL AND ?2 UNION SELECT key FROM json_each(?1))
        ) SELECT agent,max(seq) last,tokens,CASE WHEN count(cost)=count(*) THEN sum(cost) END usd,CASE WHEN sender LIKE 'schedule:%' THEN substr(sender,10) END cron FROM calls GROUP BY agent,cron",(&ids,directory))?;
    }
    tx.commit()?;
    Ok(reply)
}
