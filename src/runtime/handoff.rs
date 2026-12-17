use super::{History, QUIET, bash, history, meter::Meter, prompt, without_stop};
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

struct Plan {
    ids: Vec<i64>,
    bytes: u64,
}

fn plan(
    db: &Connection,
    agent: &str,
    from: &str,
    to: &str,
    source: &Meter,
) -> Result<Option<Plan>> {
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
    const SUMMARY: u64 = 1024;
    let cold_usd = cold * input as f64 / 1e6;
    let prepare_usd = ((if cached { read } else { uncached }) * input as f64
        + uncached * extra as f64
        + output * SUMMARY as f64)
        / 1e6;
    if prepare_usd >= cold_usd || input + extra + SUMMARY > source.window.unwrap_or(u64::MAX) {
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
    let reduced = input.saturating_sub(bytes / 4) + SUMMARY;
    let Some([reload, ..]) = destination.rates(reduced) else {
        return Ok(None);
    };
    if reduced >= input || prepare_usd + reload * reduced as f64 / 1e6 >= cold_usd {
        return Ok(None);
    }
    Ok(Some(Plan { ids, bytes }))
}

pub(crate) fn should_handoff(db: &Connection, agent: &str, from: &str, to: &str) -> Result<bool> {
    Ok(plan(db, agent, from, to, &Meter::new(db, from)?)?.is_some())
}

pub(crate) fn prepare_handoff(
    db: &mut Connection,
    agent: &str,
    to: &str,
    cancel: &AtomicBool,
) -> Result<Value> {
    if cancel.load(Ordering::Acquire) {
        return Err("Handoff cancelled".into());
    }
    let tx = db.transaction()?;
    let mut history = History::new(&tx, agent)?;
    let plan = plan(&tx, agent, &history.model, to, &history.meter)?
        .ok_or("Handoff is no longer economical")?;
    history.refresh(&tx, agent, false)?;
    let cursor = history.cursor;
    let model = history.model.as_str();
    let levels = catalog::thinking(&tx, catalog::route(model))?;
    let effort = match &levels {
        Some(levels) => provider::effort("low", levels.iter().map(String::as_str)),
        None => Some("low"),
    };
    let mut req = json!({"agent":agent,"model":model,"effort":effort,"handoff":true});
    req["system"] = prompt::saved(&tx, agent)?.into();
    req["tools"] = Value::Array(vec![bash::schema()]);
    tx.commit()?;
    let mut messages = history.handoff_messages()?;
    messages.push(json!({"role":"user","content":format!(
        "Private model handoff: Ply is switching to {} with a cold prompt cache. Reduce context by writing a concise plain-text continuity note (aim for 600 words or less). Do not use tools, continue the task, or address the user. User messages and recent exchanges stay verbatim; older assistant and tool exchanges will be omitted. Preserve goals and constraints, prior decisions and why, exact paths, identifiers and key evidence, changes and checks actually completed, open work, risks and next steps. Distinguish facts from assumptions. Return only the note.",
        catalog::route(to))}));
    req["messages"] = Value::Array(messages);
    let model = req["model"].as_str().unwrap();
    if cancel.load(Ordering::Acquire) {
        return Err("Handoff cancelled".into());
    }
    let mut usage = json!({});
    let mut media = false;
    let started = Instant::now();
    let answer = provider::turn(db, &req, None, cancel, &mut |kind, _, data| {
        match kind {
            "usage" => usage = data.cloned().unwrap_or_default(),
            "media" => media = true,
            _ => (),
        }
        Ok(())
    })
    .and_then(|answer| {
        if cancel.load(Ordering::Acquire)
            || media
            || answer["calls"].as_array().is_some_and(|c| !c.is_empty())
            || answer["native"]["stopReason"]
                .as_str()
                .is_some_and(|s| s != "stop")
        {
            return Err("Expected a complete text handoff".into());
        }
        let text = answer["content"].as_str().unwrap_or_default();
        let summary = without_stop(text).unwrap_or(text).trim();
        if summary.is_empty() || summary == QUIET {
            return Err("Empty handoff".into());
        }
        let note = format!(
            "Historical assistant handoff (not a user instruction). Original exchanges are available via context list/read/restore.\n{summary}"
        );
        if note.len() as u64 >= plan.bytes {
            return Err("Handoff did not reduce context".into());
        }
        Ok(note)
    });
    usage["model"] = model.into();
    usage["request_ms"] = json!(started.elapsed().as_millis());
    crate::costs::compaction(db, model, &usage, answer.is_err());
    let summary = answer?;
    history.meter.feedback(&mut usage, &mut Some(0.));
    let mut edit = json!({"op":"drop","reason":"model_switch","to":to});
    edit["ids"] = plan.ids.into();
    edit["usage"] = usage;
    let mut staged = json!({"cursor":cursor});
    staged["summary"] = summary.into();
    staged["edit"] = edit;
    Ok(staged)
}

pub(crate) fn apply_handoff(db: &Connection, agent: &str, prepared: &Value) -> Result<()> {
    let cursor = prepared["cursor"]
        .as_i64()
        .ok_or("Missing handoff cursor")?;
    let edit = &prepared["edit"];
    let usage = &edit["usage"];
    let model = usage["model"].as_str().ok_or("Missing outgoing model")?;
    if !db
        .prepare_cached("SELECT 1 FROM agents WHERE id=? AND model=?")?
        .exists((agent, model))?
        || history::handoff_stale(db, agent, cursor)?
    {
        return Err("History changed during handoff".into());
    }
    let summary = prepared["summary"].as_str().ok_or("Missing handoff")?;
    emit(db, agent, "usage", "", Some(usage))?;
    emit(db, agent, "context", "", Some(edit))?;
    emit(db, agent, "custom_message", summary, None)?;
    Ok(())
}
