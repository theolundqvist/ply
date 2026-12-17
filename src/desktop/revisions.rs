use super::{Connection, Result, Value, json, rows};

fn visible(body: &str) -> bool {
    !matches!(body.trim(), "" | "NO_REPLY" | "NO REPLY")
}

fn current<T>(
    c: &Connection,
    agent: &str,
    seq: i64,
    read: impl FnOnce(&str, bool, i64) -> T,
) -> Result<T> {
    let mut statement = c.prepare_cached(
        "SELECT body,folded,revision,json_extract(data,'$.reply_phase') IS 'reply' FROM desktop_events
         WHERE agent=?1 AND seq=?2 AND kind='assistant' AND key IS NULL
           AND EXISTS(SELECT 1 FROM events WHERE agent=?1 AND kind='delivery' AND seq<?2)
           AND json_extract(data,'$.compact') IS NOT 'soft'
           AND json_extract(data,'$.quiet') IS NOT 1
           AND json_extract(data,'$.synthetic') IS NOT 1
           AND json_extract(data,'$.model') IS NOT '<synthetic>'",
    )?;
    let mut found = statement.query((agent, seq))?;
    if let Some(row) = found.next()? {
        let body = row.get_ref(0)?.as_str()?;
        if visible(body) || row.get::<_, bool>(3)? {
            return Ok(read(body, row.get(1)?, row.get(2)?));
        }
    }
    Err(format!("{seq} is not a visible assistant message written by this agent").into())
}

pub(crate) fn history(c: &Connection, q: &Value) -> Result<Value> {
    let agent = q["agent"].as_str().ok_or("Missing session")?;
    let seq = q["seq"].as_i64().ok_or("Missing message sequence")?;
    let tx = c.unchecked_transaction()?;
    let mut reply = current(
        &tx,
        agent,
        seq,
        |body, folded, revision| json!({"seq":seq,"body":body,"folded":folded,"revision":revision}),
    )?;
    let mut versions = rows(
        &tx,
        "SELECT body,time,0 folded,0 revision FROM events WHERE seq=?1
         UNION ALL SELECT body,time,folded,revision FROM revisions WHERE seq=?1 ORDER BY revision",
        [seq],
    )?;
    tx.commit()?;
    let items = versions.as_array_mut().unwrap();
    for i in 1..items.len() {
        if items[i]["body"].is_null() {
            items[i]["body"] = items[i - 1]["body"].clone();
        }
    }
    reply["versions"] = versions;
    Ok(reply)
}

pub(super) fn head(c: &Connection, agent: &str) -> Result<i64> {
    Ok(
        c.prepare_cached("SELECT coalesce(max(revision),0) FROM revisions WHERE agent=?")?
            .query_row([agent], |r| r.get(0))?,
    )
}

pub(super) fn changes(c: &Connection, agent: &str, after: i64) -> Result<Value> {
    rows(
        c,
        "SELECT seq,body,revision,folded FROM desktop_events WHERE seq IN
         (SELECT seq FROM revisions WHERE agent=? AND revision>?) ORDER BY revision",
        (agent, after),
    )
}
