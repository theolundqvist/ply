use crate::{Connection, Result, Value, agents::rows, json};

pub fn snapshot(db: &Connection, req: &Value) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let mut reply = json!({"sessions":[],"events":{}});
    let directory = req["directory"].as_bool() == Some(true);
    let opened = &req["opened"];
    let ids = serde_json::to_string(opened)?;
    reply["sessions"] = rows(
        &tx,
        "SELECT id,title,state,model,effort,parent,cwd,updated,CASE WHEN state='running' THEN
            (SELECT d.time FROM inbox i JOIN events d ON d.agent=i.agent AND d.kind='delivery' AND d.seq>i.seq
             WHERE i.agent=a.id AND i.state='running' AND json_extract(d.data,'$.seq')=i.seq ORDER BY d.seq LIMIT 1)
         END started FROM agents a WHERE id IN (SELECT key FROM json_each(?1) UNION SELECT id FROM agents WHERE ?2 AND source IS NULL) ORDER BY updated DESC",
        (&ids, directory),
    )?;
    if directory {
        reply["crons"] = crate::schedule::list(&tx, None)?;
    }
    for (id, cursor) in opened.as_object().ok_or("expected open sessions")? {
        let events = rows(
            &tx,
            "SELECT seq,kind,body,CASE WHEN kind='user' THEN json_extract(data,'$.attachments') END data FROM events WHERE agent=? AND seq>? AND kind IN ('user','assistant','delta','shell','output','error','end','tool_call','tool_result') ORDER BY seq LIMIT 200",
            (id, cursor.as_i64().ok_or("invalid cursor")?),
        )?;
        if events.as_array().is_some_and(|v| !v.is_empty()) {
            reply["events"][id] = events;
        }
    }
    if directory || !reply["events"].as_object().unwrap().is_empty() {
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
