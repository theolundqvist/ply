use super::*;

const MINUTE: i64 = 60_000;

fn cache_minutes(model: &str, usage: &Value) -> Option<i64> {
    match catalog::route(model).split_once('/')? {
        ("anthropic", _) if usage["cttl"]["ephemeral1h"].as_u64().unwrap_or(0) > 0 => Some(60),
        ("anthropic", _) => Some(5),
        ("openai-codex" | "openai", id) if id.starts_with("gpt-6") => Some(30),
        _ if usage["cached"].as_u64().unwrap_or(0) > 0 => Some(5),
        _ => None,
    }
}

pub(super) fn arm(db: &Connection, agent: &str, turn: i64, end: i64) -> Result<()> {
    let last=db.prepare_cached("SELECT time,data FROM events WHERE agent=?1 AND seq>?2 AND kind='usage'
        AND NOT EXISTS(SELECT 1 FROM events WHERE seq=?2 AND json_extract(data,'$.compact') IS NOT NULL)
        AND EXISTS(SELECT 1 FROM agent_panes p JOIN agents a ON a.id=p.agent WHERE p.agent=?1 AND p.deadline IS NULL AND a.parent IS NULL)
        ORDER BY seq DESC LIMIT 1")?.query_row((agent,turn),|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?;
    let Some((time, data)) = last else {
        return Ok(());
    };
    let usage: Value = serde_json::from_str(&data)?;
    let (Some(model), Some(input)) = (usage["model"].as_str(), usage["input"].as_u64()) else {
        return Ok(());
    };
    let window = usage["context_window"]
        .as_u64()
        .or_else(|| runtime::capacity(model));
    let hard = input >= runtime::hard_limit(db, window)?;
    if !hard && input < u64::from(runtime::preferred_context(db)?) * 1000 {
        return Ok(());
    }
    let minutes = match cache_minutes(model, &usage) {
        Some(n) => n,
        None if hard => 5,
        None => return Ok(()),
    };
    let started = time - usage["request_ms"].as_i64().unwrap_or_default();
    let expires = started + minutes * MINUTE;
    let lead = if minutes <= 5 { MINUTE } else { 5 * MINUTE };
    let due = if hard { time } else { expires - lead };
    if time < expires {
        db.execute("INSERT OR REPLACE INTO context_wakes(agent,after_seq,model,input,capacity,due,expires) VALUES(?,?,?,?,?,?,?)",params![agent,end,model,input,window,due,expires])?;
    }
    Ok(())
}

// Consume and claim in the same writer transaction as normal inbox work.
pub(super) fn take(db: &Connection, agent: &str) -> Result<Option<i64>> {
    let time = now();
    let row=db.prepare_cached("DELETE FROM context_wakes WHERE agent=? AND due<=? RETURNING after_seq,model,input,capacity,expires")?
        .query_row((agent,time),|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,u64>(2)?,r.get::<_,Option<u64>>(3)?,r.get::<_,i64>(4)?))).optional()?;
    let Some((end, model, input, window, expires)) = row else {
        return Ok(None);
    };
    if time>=expires || !db.prepare_cached("SELECT 1 FROM agents a JOIN agent_panes p ON a.id=p.agent
        WHERE a.id=?1 AND a.state='idle' AND a.parent IS NULL AND a.model=?2 AND p.deadline IS NULL
        AND NOT EXISTS(SELECT 1 FROM events WHERE agent=?1 AND seq>?3)
        AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=?1 AND state IN ('pending','held','running'))")?.exists((agent,model,end))?{return Ok(None)}
    let reason = if input >= runtime::hard_limit(db, window)? {
        "Hard context limit reached. Compact now."
    } else if input >= u64::from(runtime::preferred_context(db)?) * 1000 {
        "This chat is idle and the prompt cache may expire soon. Compact stale context while it is still cached."
    } else {
        return Ok(None);
    };
    let prompt = format!(
        "{reason} Use context list, replace and drop. Preserve user requests, decisions and open work. Only manage context, then reply NO_REPLY."
    );
    Ok(Some(deliver(
        db,
        agent,
        &prompt,
        "queue",
        &format!("compact:{end}"),
        json!({"sender":"server","mode":"queue","compact":"maintenance"}),
    )?))
}
