use super::*;

const MINUTE: i64 = 60_000;

pub(super) fn arm(db: &Connection, agent: &str, turn: i64, end: i64) -> Result<()> {
    let last = db.prepare_cached("SELECT time,data FROM events WHERE agent=?1 AND seq>?2 AND kind='usage'
        AND NOT EXISTS(SELECT 1 FROM events WHERE seq=?2 AND json_extract(data,'$.compact') IS NOT NULL)
        ORDER BY seq DESC LIMIT 1")?.query_row((agent,turn),|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?;
    let Some((time, data)) = last else {
        return Ok(());
    };
    let usage: Value = serde_json::from_str(&data)?;
    let Some(model) = usage["model"].as_str() else {
        return Ok(());
    };
    let Some(minutes) = runtime::cache_minutes(model, &usage) else {
        return Ok(());
    };
    let Some(input) = runtime::context_input(&usage) else {
        return Ok(());
    };
    let window = usage["context_window"]
        .as_u64()
        .or_else(|| runtime::capacity(model));
    let started = time - usage["request_ms"].as_i64().unwrap_or_default();
    let expires = started + minutes * MINUTE;
    let lead = if minutes <= 5 { MINUTE } else { 5 * MINUTE };
    let due = if input >= runtime::hard_limit(db, window)? {
        time
    } else {
        expires - lead
    };
    if now() < expires {
        db.execute("INSERT OR REPLACE INTO context_wakes(agent,after_seq,model,input,capacity,due,expires) VALUES(?,?,?,?,?,?,?)",params![agent,end,model,input,window,due,expires])?;
    }
    Ok(())
}

pub(super) fn restore(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    let mut stmt = db.prepare(
        "SELECT a.id,e.seq,json_extract(e.data,'$.seq')
        FROM agents a JOIN events e ON e.seq=(SELECT max(seq) FROM events WHERE agent=a.id)
        WHERE a.updated>=? AND a.state='idle' AND e.kind='end' AND e.key IS NULL
          AND json_extract(e.data,'$.state')='idle' AND json_extract(e.data,'$.stopped')=0
          AND json_type(e.data,'$.seq')='integer'
          AND NOT EXISTS(SELECT 1 FROM context_wakes WHERE agent=a.id)",
    )?;
    let mut rows = stmt.query([now() - 60 * MINUTE])?;
    while let Some(row) = rows.next()? {
        arm(db, row.get_ref(0)?.as_str()?, row.get(2)?, row.get(1)?)?;
    }
    drop(rows);
    drop(stmt);
    tx.commit()?;
    Ok(())
}

pub(super) fn start(tx: rusqlite::Transaction<'_>, agent: String) -> Result<()> {
    let wake = tx.query_row("SELECT w.after_seq,w.input,w.expires FROM context_wakes w JOIN agents a ON a.id=w.agent
        WHERE w.agent=?1 AND w.due<=?2 AND w.expires>?2 AND a.state='idle' AND a.model=w.model
        AND NOT EXISTS(SELECT 1 FROM agent_panes WHERE agent=?1 AND deadline IS NOT NULL)
        AND NOT EXISTS(SELECT 1 FROM events WHERE agent=?1 AND seq>w.after_seq)
        AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=?1 AND state IN ('pending','held','running'))",
        (&agent,now()),|r|Ok((r.get::<_,i64>(0)?,r.get::<_,u64>(1)?,r.get::<_,i64>(2)?))).optional()?;
    let Some((end, input, expires)) = wake else {
        tx.execute(
            "DELETE FROM context_wakes WHERE agent=? AND due<=?",
            (&agent, now()),
        )?;
        tx.commit()?;
        return Ok(());
    };
    let Some(cancel) = register(tx, &agent, true)? else {
        return Ok(());
    };
    let name = agent.clone();
    if let Err(e) = thread::Builder::new().name(format!("compact-{end}")).spawn(move || {
        let result = std::panic::catch_unwind(|| -> Result<()> {
            let mut db = worker_db()?;
            let preparation = runtime::Preparation::Idle { end, input, expires };
            let result = runtime::prepare_context(&mut db,&name,preparation,&cancel);
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Ok(Some(cursor)) = &result && !cancel.load(Ordering::Acquire)
                && tx.prepare_cached("SELECT 1 FROM context_wakes WHERE agent=?1 AND after_seq=?2
                    AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=?1 AND state IN ('pending','held','running'))")?.exists((&name,end))? {
                runtime::apply_handoff(&tx,&name,preparation.generation(),*cursor)?;
            }
            tx.execute("DELETE FROM context_wakes WHERE agent=? AND after_seq=?",(&name,end))?;
            tx.commit()?;
            result.map(|_| ())
        }).unwrap_or_else(|_| Err("idle cleanup panicked".into()));
        if let Err(e) = result && !cancel.load(Ordering::Acquire) {
            eprintln!("Compacting {name}: {e}");
        }
        ACTIVE.lock().unwrap().turns.remove(&name);
        dispatch();
    }) {
        ACTIVE.lock().unwrap().turns.remove(&agent);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_deadlines_use_cache_lifetime_and_live_context() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        db.execute("INSERT INTO settings VALUES('preferred_context','350')", [])
            .unwrap();
        for (model, usage, minutes, input) in [
            (
                "astra",
                json!({"model":"astra","input":189971,"request_ms":7000}),
                25,
                189971,
            ),
            ("sol", json!({"model":"sol","input":35000}), 25, 35000),
            (
                "opus",
                json!({"model":"opus","input":90000,"cttl":{"ephemeral1h":1}}),
                55,
                90000,
            ),
            ("fable", json!({"model":"fable","input":150000}), 4, 150000),
            (
                "neon",
                json!({"model":"neon","input":2800000,"context_used":81868,"agy_turn_ms":700000,"cached":1500000}),
                4,
                81868,
            ),
        ] {
            let time = now();
            db.execute("INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES(?1,'','',?1,'high',?2,?2)",(model,time)).unwrap();
            let turn = emit(&db, model, "user", "test", None).unwrap();
            let last = emit(&db, model, "usage", "", Some(&usage)).unwrap();
            let end = emit(
                &db,
                model,
                "end",
                "",
                Some(&json!({"state":"idle","stopped":false,"seq":turn})),
            )
            .unwrap();
            arm(&db, model, turn, end).unwrap();
            let (due,used):(i64,i64)=db.query_row("SELECT due-time,input FROM context_wakes JOIN events USING(agent) WHERE events.seq=?",[last],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
            assert_eq!(
                due,
                minutes * MINUTE - usage["request_ms"].as_i64().unwrap_or_default()
            );
            assert_eq!(used, input);
        }
        db.execute("DELETE FROM context_wakes", []).unwrap();
        restore(&db).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM context_wakes", [], |r| r
                .get::<_, usize>(0))
                .unwrap(),
            5
        );
    }
}
