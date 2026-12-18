use super::{Connection, Result, Value, json, rows};
use std::collections::{BTreeMap, btree_map::Entry};

fn visible(body: &str) -> bool {
    !matches!(body.trim(), "" | "NO_REPLY" | "NO REPLY")
}

fn published(
    c: &Connection,
    agent: &str,
    start: i64,
    end: i64,
    mut visit: impl FnMut(i64, &str, bool, i64),
) -> Result<()> {
    let mut statement = c.prepare_cached(
        "SELECT seq,body,folded,revision,json_extract(data,'$.reply_phase') IS 'reply' FROM desktop_events
         WHERE agent=?1 AND seq BETWEEN ?2 AND ?3 AND kind='assistant' AND key IS NULL
           AND seq>(SELECT min(seq) FROM events WHERE agent=?1 AND kind='delivery')
           AND json_extract(data,'$.compact') IS NOT 'soft'
           AND json_extract(data,'$.handoff') IS NULL
           AND json_extract(data,'$.reply_phase') IS NOT 'progress'
           AND json_extract(data,'$.quiet') IS NOT 1
           AND json_extract(data,'$.synthetic') IS NOT 1
           AND json_extract(data,'$.model') IS NOT '<synthetic>'",
    )?;
    let mut found = statement.query((agent, start, end))?;
    while let Some(row) = found.next()? {
        let mut body = row.get_ref(1)?.as_str()?;
        if row.get::<_, bool>(4)? {
            body = crate::runtime::reply::saved_reply(body);
        } else if !visible(body) {
            continue;
        }
        visit(row.get(0)?, body, row.get(2)?, row.get(3)?);
    }
    Ok(())
}

fn reply(seq: i64, body: &str, folded: bool, revision: i64) -> Value {
    json!({"seq":seq,"body":body,"folded":folded,"revision":revision})
}

fn one(c: &Connection, agent: &str, seq: i64) -> Result<Value> {
    let mut result = None;
    published(c, agent, seq, seq, |seq, body, folded, revision| {
        result = Some(reply(seq, body, folded, revision));
    })?;
    result.ok_or_else(|| format!("{seq} is not a published reply written by this agent").into())
}

pub(crate) fn read(c: &Connection, agent: &str, args: &[String]) -> Result<Value> {
    let parse = |s: &str| {
        s.parse::<i64>()
            .map_err(|_| format!("invalid reply sequence: {s}"))
    };
    match args {
        [flag, seq] if flag == "--history" => return versions(c, agent, parse(seq)?),
        _ if args.is_empty() || args.iter().any(|s| s.starts_with("--")) => {
            return Err("usage: ply reply read SEQ|A..B ... | ply reply read --history SEQ".into());
        }
        [seq] if !seq.contains("..") => return one(c, agent, parse(seq)?),
        _ => {}
    }
    let tx = c.unchecked_transaction()?;
    let mut replies = BTreeMap::new();
    for arg in args {
        if let Some((start, end)) = arg.split_once("..") {
            let (start, end) = (parse(start)?, parse(end)?);
            if start > end {
                return Err(format!("invalid reply range: {arg}").into());
            }
            published(&tx, agent, start, end, |seq, body, folded, revision| {
                replies
                    .entry(seq)
                    .or_insert_with(|| reply(seq, body, folded, revision));
            })?;
        } else if let Entry::Vacant(slot) = replies.entry(parse(arg)?) {
            let seq = *slot.key();
            slot.insert(one(&tx, agent, seq)?);
        }
    }
    tx.commit()?;
    Ok(Value::Array(replies.into_values().collect()))
}

pub(crate) fn history(c: &Connection, q: &Value) -> Result<Value> {
    let agent = q["agent"].as_str().ok_or("Missing session")?;
    let seq = q["seq"].as_i64().ok_or("Missing message sequence")?;
    versions(c, agent, seq)
}

fn versions(c: &Connection, agent: &str, seq: i64) -> Result<Value> {
    let tx = c.unchecked_transaction()?;
    let mut reply = one(&tx, agent, seq)?;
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
