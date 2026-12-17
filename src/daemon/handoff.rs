use super::*;

fn finish(db: &mut Connection, agent: &str, seq: i64, prepared: Option<i64>) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let switch = tx
        .query_row(
            "SELECT target,effort FROM model_handoffs WHERE seq=?",
            [seq],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((target, effort)) = switch else {
        return Ok(());
    };
    if let Some(prepared) = prepared {
        runtime::apply_handoff(&tx, agent, seq, prepared)?;
    }
    tx.execute("DELETE FROM model_handoffs WHERE seq=?", [seq])?;
    tx.execute(
        "UPDATE agents SET model=?,effort=?,resolved_effort=NULL WHERE id=?",
        (&target, &effort, agent),
    )?;
    tx.commit()?;
    Ok(())
}

fn run(agent: String, seq: i64, target: String, cancel: Arc<AtomicBool>) {
    let result = std::panic::catch_unwind(|| {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut db = worker_db()?;
        let cursor = runtime::prepare_handoff(&mut db, &agent, seq, &target, &cancel)?;
        finish(&mut db, &agent, seq, Some(cursor))
    })
    .unwrap_or_else(|_| Err("handoff panicked".into()));
    if let Err(e) = result
        && !cancel.load(Ordering::Acquire)
    {
        eprintln!("Preparing {agent} for {target}: {e}");
        if let Err(e) = worker_db().and_then(|mut db| finish(&mut db, &agent, seq, None)) {
            fail(format!("Switching {agent} to {target}: {e}"));
        }
    }
    ACTIVE.lock().unwrap().turns.remove(&agent);
    dispatch();
}

pub(super) fn start(
    db: &mut Connection,
    agent: String,
    seq: i64,
    target: String,
    cancel: Arc<AtomicBool>,
) -> Result<()> {
    let name = agent.clone();
    if let Err(e) = thread::Builder::new()
        .name(format!("handoff-{seq}"))
        .spawn(move || run(name, seq, target, cancel))
    {
        ACTIVE.lock().unwrap().turns.remove(&agent);
        eprintln!("Starting handoff for {agent}: {e}");
        finish(db, &agent, seq, None)?;
        dispatch();
    }
    Ok(())
}
