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

pub(crate) fn compacting(agent: &str, seq: i64) {
    ACTIVE
        .lock()
        .unwrap()
        .turns
        .get_mut(agent)
        .unwrap()
        .warm_handoff = Some(seq);
}

pub(crate) fn warm_handoff(agent: &str, seq: i64) -> bool {
    ACTIVE
        .lock()
        .unwrap()
        .turns
        .get(agent)
        .is_some_and(|turn| turn.warm_handoff == Some(seq))
}

pub(crate) fn cancel_preparation(agent: &str) {
    if let Some(cancel) = ACTIVE
        .lock()
        .unwrap()
        .turns
        .get(agent)
        .and_then(|turn| turn.preparation.as_ref())
    {
        cancel.store(true, Ordering::Release);
    }
}

pub(crate) fn advance(db: &mut Connection, agent: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some((seq, target)) = tx
        .query_row(
            "SELECT seq,target FROM model_handoffs WHERE agent=?",
            [agent],
            |r| Ok((r.get(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE.lock().unwrap();
        let turn = active.turns.get_mut(agent).expect("registered turn");
        if turn.cancel.load(Ordering::Acquire) {
            return Err("interrupted".into());
        }
        turn.preparation = Some(cancel.clone());
    }
    tx.commit()?;
    let result = prepare(agent, seq, &target, &cancel);
    ACTIVE
        .lock()
        .unwrap()
        .turns
        .get_mut(agent)
        .unwrap()
        .preparation = None;
    result
}

fn fallback(
    db: &mut Connection,
    agent: &str,
    seq: i64,
    error: &dyn std::fmt::Display,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let switch = tx
        .query_row(
            "SELECT target,effort FROM model_handoffs WHERE seq=? AND agent=?",
            (seq, agent),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((target, effort)) = switch else {
        return Ok(());
    };
    tx.execute("DELETE FROM model_handoffs WHERE seq=?", [seq])?;
    tx.execute(
        "UPDATE agents SET model=?,effort=?,resolved_effort=NULL WHERE id=?",
        (&target, &effort, agent),
    )?;
    let message =
        format!("Could not prepare context for {target}; switched without trimming. {error}");
    emit(&tx, agent, "error", &message, None)?;
    tx.commit()?;
    Ok(())
}

fn prepare(agent: &str, seq: i64, target: &str, cancel: &AtomicBool) -> Result<()> {
    let result = std::panic::catch_unwind(|| {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut db = crate::db()?;
        let cursor = runtime::prepare_context(
            &mut db,
            agent,
            runtime::Preparation::Switch { seq, target },
            cancel,
        )?;
        finish(&mut db, agent, seq, cursor)
    })
    .unwrap_or_else(|_| Err("handoff panicked".into()));
    if let Err(e) = result
        && !cancel.load(Ordering::Acquire)
    {
        fallback(&mut crate::db()?, agent, seq, &e)?;
    }
    Ok(())
}

fn run(agent: String, seq: i64, target: String, cancel: Arc<AtomicBool>) {
    if let Err(e) = prepare(&agent, seq, &target, &cancel) {
        fail(format!("Switching {agent} to {target}: {e}"));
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
    let destination = target.clone();
    if let Err(e) = thread::Builder::new()
        .name(format!("handoff-{seq}"))
        .spawn(move || run(name, seq, destination, cancel))
    {
        ACTIVE.lock().unwrap().turns.remove(&agent);
        fallback(db, &agent, seq, &e)?;
        dispatch();
    }
    Ok(())
}
