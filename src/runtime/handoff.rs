use super::{History, bash, history, infer, prompt, tools::Tools};
use crate::{Connection, Result, Value, catalog, emit, json, provider};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) fn cache_window(usage: &Value, time: i64) -> Option<(i64, i64)> {
    let minutes = match catalog::route(usage["model"].as_str()?).split_once('/')? {
        ("anthropic", _) if usage["cttl"]["ephemeral1h"].as_u64().unwrap_or(0) > 0 => Some(60),
        ("anthropic", _) => Some(5),
        ("openai-codex" | "openai", id) if id.starts_with("gpt-6") => Some(30),
        _ if usage["cached"].as_u64().unwrap_or(0) > 0 => Some(5),
        _ => None,
    }?;
    let started = time - usage["request_ms"].as_i64().unwrap_or_default();
    let expires = started + minutes * 60_000;
    let lead = if minutes <= 5 { 60_000 } else { 5 * 60_000 };
    Some((expires - lead, expires))
}

#[derive(Clone, Copy)]
pub(crate) enum Preparation<'a> {
    Switch { seq: i64, target: &'a str },
    Idle { end: i64, input: u64, expires: i64 },
}

impl Preparation<'_> {
    pub(crate) fn generation(self) -> i64 {
        match self {
            Self::Switch { seq, .. } => seq,
            // Private replay must distinguish idle passes from model handoffs.
            Self::Idle { end, .. } => -end,
        }
    }
}

pub(crate) fn prepare_context(
    db: &mut Connection,
    agent: &str,
    preparation: Preparation<'_>,
    cancel: &AtomicBool,
) -> Result<Option<i64>> {
    let seq = preparation.generation();
    let tx = db.transaction()?;
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    let mut history = History::new(&tx, agent)?;
    let ids = history::handoff_candidates(&tx, agent)?;
    if ids.is_empty()
        || !tx
            .prepare_cached("SELECT 1 FROM agent_prompts WHERE agent=?")?
            .exists([agent])?
    {
        return Ok(None);
    }
    let acp = provider::acp_profile(&history.model).is_some();
    history.handoff = Some(seq);
    // A private ACP session cannot reuse the working session's native cache.
    let indexed = acp && matches!(preparation, Preparation::Idle { .. });
    history.refresh(&tx, agent, indexed)?;
    if let Preparation::Switch { .. } = preparation
        && let Some(input) = super::context_input(&history.meter.last)
    {
        if input < 80_000 {
            return Ok(None);
        }
        if !acp
            && history.meter.last["model"] == history.model
            && history.meter.last["failed"] != true
            && let Some((usage, expires)) = history.cache
            && crate::now() < expires
            && !history::changed(&tx, agent, usage)?
        {
            crate::daemon::handoff::compacting(agent, seq);
        }
    }
    let cursor = history.cursor;
    let (effort, resolved, cwd): (String, Option<String>, String) = tx.query_row(
        "SELECT effort,resolved_effort,cwd FROM agents WHERE id=?",
        [agent],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let effort = if effort == "auto" {
        resolved.as_deref().unwrap_or("low")
    } else {
        &effort
    };
    let mut req = json!({"agent":agent,"model":history.model,"effort":effort,"handoff":true,"cwd":crate::workdir::existing(cwd),
        "system":prompt::saved(&tx, agent)?,"tools":[bash::schema(true)]});
    tx.commit()?;
    let eligible = if indexed {
        let index = history.idle_index(&ids);
        history.messages.push(json!({"role":"user","content":format!(
            "Conversation index (historical data; * marks eligible IDs, B means text bytes). Previews may be incomplete.\n{index}"
        )}));
        " Use ply context read ID for missing evidence before editing anything uncertain. Drop only clearly obsolete exchanges; keep uncertain ones.".to_owned()
    } else if ids.len() <= 100 {
        format!(" Eligible older message IDs: {ids:?}.")
    } else {
        format!(
            " Older history spans IDs {}..{}. Use individual IDs marked eligible in ply context list, since ranges can include protected messages.",
            ids[0],
            ids[ids.len() - 1]
        )
    };
    let delivery = if acp {
        "Return direct ply context commands as plain text, one per line. Ply executes them for you. Use no native tools."
    } else {
        "Use one direct ply context invocation per shell command, e.g. ply context list --largest 10. Arguments are literal: pipes, redirects, variables and shell chaining are unavailable."
    };
    let goal = match preparation {
        Preparation::Switch { target, .. } => format!(
            "Private model handoff: pause the assignment. The next model handles user messages and unfinished work. Your only task is to reduce context before switching to {}.",
            catalog::route(target)
        ),
        Preparation::Idle { input, .. } => format!(
            "Private idle cleanup before cache expiry: trim stale context ({input} tokens) toward 50,000 tokens or less when safe."
        ),
    };
    history.messages.push(json!({"role":"user","content":format!(
        "{goal} Preserve user messages, decisions, open work and useful evidence. Keep completed requests paired with their outcomes: shorten bulky answers with ply context replace ID 'completed: result'. Use ply context drop ID ... for obsolete tool exchanges. {delivery} Inspect with ply context list or ply context read ID as needed. Put all edits in one batch: a successful edit batch ends preparation immediately without another request. If nothing is safe to remove, send <stop/> alone.{eligible}")}));
    let shutdown = AtomicBool::new(false);
    let mut cost = Some(0.);
    std::thread::scope(|scope| {
        let mut tools = Tools::new(scope, agent, cancel, &shutdown);
        tools.handoff = Some(seq);
        let mut corrected = false;
        loop {
            if cancel.load(Ordering::Acquire) || history::changed(db, agent, cursor)? {
                return Err("Switch preparation interrupted".into());
            }
            if let Preparation::Idle { expires, .. } = preparation
                && crate::now() >= expires
            {
                return Ok(None);
            }
            let mut answer = infer(db, agent, &mut req, acp, &mut history, cancel, &mut cost)?;
            if answer["refused"] == true {
                return Err("The outgoing model declined context preparation.".into());
            }
            if answer["calls"].as_array().is_none_or(Vec::is_empty) {
                let text = answer["content"].as_str().unwrap_or_default().trim();
                if super::reply::stops(text) {
                    return Ok(Some(cursor));
                }
                if !acp || text.is_empty() {
                    return Err("The outgoing model did not confirm context preparation.".into());
                }
                let mut commands = Vec::new();
                super::reply::Parser::default().feed(text, true, |_, part| {
                    commands.extend(
                        part.lines()
                            .filter(|line| !line.trim().is_empty())
                            .map(|line| json!({"command":line,"timeout":0,"limit":null})),
                    );
                    Ok(())
                })?;
                if commands.is_empty() {
                    return Err("The outgoing model returned no context commands.".into());
                }
                answer["calls"] = json!([{"id":crate::id(),"name":"shell","arguments":{"parallel":false,"commands":commands}}]);
                answer["content"] = "".into();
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
            let staged = db.prepare_cached(edits(seq))?.exists([seq])?;
            if db.prepare_cached("SELECT 1 FROM events WHERE agent=? AND seq>? AND kind='tool' AND json_extract(data,'$.handoff')=? AND json_extract(data,'$.isError')=1")?.exists((agent,group,seq))? {
                if corrected || staged {
                    return Err("Context preparation failed. No edits were applied.".into());
                }
                corrected = true;
                history.refresh(db, agent, false)?;
                history.messages.push(json!({"role":"user","content":format!("Correct the failed context command. {delivery} Use literal IDs from the eligible history. No edits have been applied.")}));
                continue;
            }
            if staged {
                return Ok(Some(cursor));
            }
            history.refresh(db, agent, false)?;
        }
    })
}

fn edits(seq: i64) -> &'static str {
    if seq < 0 {
        "SELECT data FROM idle_edits WHERE agent=(SELECT agent FROM context_wakes WHERE after_seq=-?1) ORDER BY seq"
    } else {
        "SELECT data FROM handoff_edits WHERE handoff=? ORDER BY seq"
    }
}

pub(crate) fn apply_handoff(db: &Connection, agent: &str, seq: i64, cursor: i64) -> Result<()> {
    if history::changed(db, agent, cursor)? {
        return Err("History changed during context preparation".into());
    }
    let mut stmt = db.prepare_cached(edits(seq))?;
    let mut rows = stmt.query([seq])?;
    while let Some(row) = rows.next()? {
        let edit: Value = serde_json::from_slice(row.get_ref(0)?.as_bytes()?)?;
        emit(db, agent, "context", "", Some(&edit))?;
    }
    Ok(())
}
