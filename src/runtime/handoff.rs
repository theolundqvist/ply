use super::{History, bash, history, infer, meter::Meter, prompt, tools::Tools};
use crate::{Connection, Result, Value, catalog, emit, json, now, provider};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

pub(crate) fn cache_minutes(model: &str, usage: &Value) -> Option<i64> {
    match catalog::route(model).split_once('/')? {
        ("anthropic", _) if usage["cttl"]["ephemeral1h"].as_u64().unwrap_or(0) > 0 => Some(60),
        ("anthropic", _) => Some(5),
        ("openai-codex" | "openai", id) if id.starts_with("gpt-6") => Some(30),
        _ if usage["cached"].as_u64().unwrap_or(0) > 0 => Some(5),
        _ => None,
    }
}

fn warm(model: &str, usage: &Value, elapsed: i64) -> bool {
    cache_minutes(model, usage).is_some_and(|minutes| {
        let age = elapsed.saturating_add(usage["request_ms"].as_i64().unwrap_or_default());
        (0..minutes * 60_000).contains(&age)
    })
}

fn plan(
    db: &Connection,
    agent: &str,
    from: &str,
    to: &str,
    source: &Meter,
) -> Result<Option<Vec<i64>>> {
    if catalog::route(from) == catalog::route(to) || provider::acp_profile(from).is_some() {
        return Ok(None);
    }
    let mut stmt = db.prepare_cached(
        "SELECT seq,time,data FROM events INDEXED BY transcript WHERE agent=?1 AND kind='usage' AND key IS NULL
         AND EXISTS (SELECT 1 FROM agent_prompts WHERE agent=?1) ORDER BY seq DESC",
    )?;
    let mut rows = stmt.query([agent])?;
    let Some(last) = rows.next()? else {
        return Ok(None);
    };
    let usage: Value = serde_json::from_slice(last.get_ref(2)?.as_bytes()?)?;
    let Some(input) = usage["input"].as_u64() else {
        return Ok(None);
    };
    if usage["model"].as_str().map(catalog::route) != Some(catalog::route(from))
        || !usage["request_ms"].is_u64()
        || usage["failed"] == true
        || history::changed(db, agent, last.get(0)?)?
    {
        return Ok(None);
    }
    let time = now();
    let cached = warm(from, &usage, time - last.get::<_, i64>(1)?);
    let extra = usage["output"].as_u64().unwrap_or_default() + 160;
    let Some([fresh, read, output, write]) = source.rates(input + extra) else {
        return Ok(None);
    };
    let destination = Meter::new(db, to)?;
    let Some([cold, ..]) = destination.rates(input) else {
        return Ok(None);
    };
    let uncached = if usage["cttl"]["ephemeral1h"].as_u64().unwrap_or(0) > 0 {
        2. * fresh
    } else if usage["cache_write"].as_u64().unwrap_or(0) > 0 {
        write.max(fresh)
    } else {
        fresh
    };
    const TOOL_OUTPUT: u64 = 1024;
    let cold_usd = cold * input as f64 / 1e6;
    let prepare_usd = ((if cached { read } else { uncached }) * input as f64
        + uncached * extra as f64
        + output * TOOL_OUTPUT as f64)
        / 1e6;
    if prepare_usd >= cold_usd || input + extra + TOOL_OUTPUT > source.window.unwrap_or(u64::MAX) {
        return Ok(None);
    }
    while let Some(row) = rows.next()? {
        let elapsed = time - row.get::<_, i64>(1)?;
        if elapsed >= 3_600_000 {
            break;
        }
        let prior: Value = serde_json::from_slice(row.get_ref(2)?.as_bytes()?)?;
        if prior["model"].as_str().map(catalog::route) == Some(catalog::route(to))
            && prior["failed"] != true
            && prior["request_ms"].is_u64()
        {
            if warm(to, &prior, elapsed) && !history::changed(db, agent, row.get(0)?)? {
                return Ok(None);
            }
            break;
        }
    }
    let (ids, bytes) = history::handoff_candidates(db, agent)?;
    let reduced = input.saturating_sub(bytes / 4);
    let Some([reload, ..]) = destination.rates(reduced) else {
        return Ok(None);
    };
    if reduced >= input || prepare_usd + reload * reduced as f64 / 1e6 >= cold_usd {
        return Ok(None);
    }
    Ok(Some(ids))
}

pub(crate) fn should_handoff(db: &Connection, agent: &str, from: &str, to: &str) -> Result<bool> {
    Ok(plan(db, agent, from, to, &Meter::new(db, from)?)?.is_some())
}

pub(crate) fn prepare_handoff(
    db: &mut Connection,
    agent: &str,
    seq: i64,
    to: &str,
    cancel: &AtomicBool,
) -> Result<Option<i64>> {
    let tx = db.transaction()?;
    let mut history = History::new(&tx, agent)?;
    let Some(ids) = plan(&tx, agent, &history.model, to, &history.meter)? else {
        return Ok(None);
    };
    history.handoff = Some(seq);
    history.refresh(&tx, agent, false)?;
    let cursor = history.cursor;
    let (effort, resolved): (String, Option<String>) = tx.query_row(
        "SELECT effort,resolved_effort FROM agents WHERE id=?",
        [agent],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let effort = if effort == "auto" {
        resolved.as_deref().unwrap_or("low")
    } else {
        &effort
    };
    let mut req = json!({"agent":agent,"model":history.model,"effort":effort,"handoff":true,
        "system":prompt::saved(&tx, agent)?,"tools":[bash::schema(true)]});
    tx.commit()?;
    let eligible = if ids.len() <= 100 {
        format!(" Eligible older message IDs: {ids:?}.")
    } else {
        format!(
            " Older history spans IDs {}..{}.",
            ids[0],
            ids[ids.len() - 1]
        )
    };
    history.messages.push(json!({"role":"user","content":format!(
        "Private model handoff: switching to {} with a cold cache. Reduce context using direct context commands only. Preserve user messages, decisions, open work and useful evidence. Inspect with context list or context read ID as needed. Batch selective edits together: context drop ID ... or context replace ID 'retained facts'. The switch follows that batch. If nothing is safe to remove, send <stop/> alone.{eligible}",
        catalog::route(to))}));
    let shutdown = AtomicBool::new(false);
    let mut cost = Some(0.);
    let started = Instant::now();
    std::thread::scope(|scope| {
        let mut tools = Tools::new(scope, agent, cancel, &shutdown);
        tools.handoff = Some(seq);
        loop {
            if cancel.load(Ordering::Acquire) || history::changed(db, agent, cursor)? {
                return Err("Switch preparation interrupted".into());
            }
            let remaining = 18_f64 - started.elapsed().as_secs_f64();
            if remaining <= 0. {
                return Ok(Some(cursor));
            }
            req["handoff_timeout"] = remaining.into();
            let mut answer = infer(db, agent, &mut req, false, &mut history, cancel, &mut cost)?;
            if answer["calls"].as_array().is_none_or(Vec::is_empty) {
                return Ok(Some(cursor));
            }
            let body = answer["content"].take();
            answer["model"] = history.model.as_str().into();
            answer["handoff"] = seq.into();
            let group = emit(
                db,
                agent,
                "assistant",
                body.as_str().unwrap_or_default(),
                Some(&answer),
            )?;
            history.refresh(db, agent, false)?;
            tools.execute(db, answer["calls"].as_array_mut().unwrap(), group, &history)?;
            if db
                .prepare_cached("SELECT 1 FROM handoff_edits WHERE handoff=?")?
                .exists([seq])?
            {
                return Ok(Some(cursor));
            }
            history.refresh(db, agent, false)?;
        }
    })
}

pub(crate) fn apply_handoff(db: &Connection, agent: &str, seq: i64, cursor: i64) -> Result<()> {
    if history::changed(db, agent, cursor)? {
        return Err("History changed during model switch".into());
    }
    let mut stmt =
        db.prepare_cached("SELECT data FROM handoff_edits WHERE handoff=? ORDER BY seq")?;
    let mut rows = stmt.query([seq])?;
    while let Some(row) = rows.next()? {
        let edit: Value = serde_json::from_slice(row.get_ref(0)?.as_bytes()?)?;
        emit(db, agent, "context", "", Some(&edit))?;
    }
    Ok(())
}
