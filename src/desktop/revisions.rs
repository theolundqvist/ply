use super::{Connection, Result, Value, json, rows};
use rusqlite::TransactionBehavior;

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

fn append(c: &Connection, agent: &str, seq: i64, body: Option<&str>, folded: bool) -> Result<i64> {
    c.prepare_cached("INSERT INTO revisions(agent,seq,body,folded,time) VALUES(?,?,?,?,?)")?
        .execute((agent, seq, body, folded, crate::now()))?;
    Ok(c.last_insert_rowid())
}

pub(crate) fn revise(c: &mut Connection, caller: &str, args: &[String]) -> Result<Value> {
    let [seq, old, new] = args else {
        return Err("usage: ply revise SEQ OLD NEW".into());
    };
    let seq = seq.parse()?;
    if old.is_empty() {
        return Err("OLD must not be empty".into());
    }
    if old == new {
        return Err("OLD and NEW are identical".into());
    }
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (mut body, folded) = current(&tx, caller, seq, |body, folded, _| {
        (body.to_owned(), folded)
    })?;
    let start = body.find(old).ok_or("OLD not found in current message")?;
    if body.rfind(old) != Some(start) {
        return Err("OLD is ambiguous; include more surrounding text".into());
    }
    body.replace_range(start..start + old.len(), new);
    if !visible(&body) {
        return Err("Revised message must not be blank or silent".into());
    }
    let revision = append(&tx, caller, seq, Some(&body), folded)?;
    tx.commit()?;
    Ok(json!({"seq":seq,"revision":revision,"folded":folded}))
}

pub(crate) fn fold(
    c: &mut Connection,
    caller: &str,
    args: &[String],
    folded: bool,
) -> Result<Value> {
    if args.is_empty() {
        let op = if folded { "fold" } else { "unfold" };
        return Err(format!("usage: ply {op} SEQ [SEQ...]").into());
    }
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut changed = Vec::new();
    for arg in args {
        let seq = arg.parse()?;
        if current(&tx, caller, seq, |_, folded, _| folded)? != folded {
            append(&tx, caller, seq, None, folded)?;
            changed.push(seq);
        }
    }
    tx.commit()?;
    Ok(json!({"folded":folded,"changed":changed}))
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
