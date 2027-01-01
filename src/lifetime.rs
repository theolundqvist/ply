//! The desktop owns the set of open panes, not a connection lease. Going
//! offline or quitting with the workspace intact must not close anything.
use crate::{Connection, Result, Value, agents, daemon, now, process_group};
use rusqlite::TransactionBehavior;

const UNDO_MS: i64 = 30_000;
const STRAY_IDLE_MS: i64 = 10 * 60 * 1000;
const SUBAGENT_IDLE_MS: i64 = 3 * 60 * 60 * 1000;

pub(super) fn close_idle_subagents(c: &mut Connection) -> Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Close only this session: a nested worker may still have its own pane or schedule.
    let closed = tx.prepare(
        "UPDATE agents AS a SET state='killed'
         WHERE a.parent IS NOT NULL AND a.state IN ('idle','interrupted','error') AND a.updated<=?1
           AND NOT EXISTS (SELECT 1 FROM agent_panes WHERE agent=a.id)
           AND NOT EXISTS (SELECT 1 FROM placements p,json_each(p.data,'$.agents') j WHERE j.value=a.id)
           AND NOT EXISTS (SELECT 1 FROM automations WHERE next IS NOT NULL AND (owner=a.id OR target=a.id OR creator=a.id))
           AND NOT EXISTS (SELECT 1 FROM inbox WHERE agent=a.id AND state IN ('running','pending','held'))
           AND NOT EXISTS (SELECT 1 FROM jobs WHERE (owner=a.id OR creator=a.id) AND (ended IS NULL OR ended>?1 OR notified=0))
           AND NOT EXISTS (SELECT 1 FROM agents child WHERE child.parent=a.id AND child.state='running')
           AND NOT EXISTS (SELECT 1 FROM subscriptions s JOIN agents t ON t.id=s.target WHERE s.owner=a.id AND t.state='running')
           AND NOT EXISTS (SELECT 1 FROM import_moves WHERE agent=a.id AND acked=0)
           AND NOT EXISTS (SELECT 1 FROM import_continuations WHERE agent=a.id)
           AND NOT EXISTS (SELECT 1 FROM file_requests WHERE agent=a.id AND state='pending')
         RETURNING id",
    )?
    .query_map([now() - SUBAGENT_IDLE_MS], |r| r.get::<_, String>(0))?
    .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in &closed {
        // Keep `updated`: a cleanup is not activity.
        tx.execute(
            "INSERT INTO events(agent,kind,body,time) VALUES(?,'killed','idle for three hours without an open pane',?)",
            (id, now()),
        )?;
    }
    if !closed.is_empty() {
        tx.execute("DELETE FROM subscriptions WHERE EXISTS (SELECT 1 FROM agents WHERE id=owner AND state='killed')", [])?;
    }
    tx.commit()?;
    for id in &closed {
        if let Err(e) = process_group::kill(id) {
            eprintln!("stopping processes of closed agent {id}: {e}");
        }
    }
    if !closed.is_empty() {
        daemon::wake();
    }
    Ok(())
}

/// Once a subagent has reported and stayed idle, nobody uses what it left running.
pub fn sweep_processes(c: &Connection) -> Result<()> {
    process_group::sweep(c, now() - STRAY_IDLE_MS)
}

pub fn sync(c: &mut Connection, opened: &Value) -> Result<Value> {
    let ids: Vec<String> = serde_json::from_value(opened.clone())?;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snapshot = opened.to_string();
    tx.execute(
        "DELETE FROM context_wakes WHERE agent IN (SELECT agent FROM agent_panes)
         AND agent NOT IN (SELECT value FROM json_each(?))",
        [&snapshot],
    )?;
    if tx.execute(
        "INSERT OR IGNORE INTO settings VALUES('pane_lifetime','1')",
        [],
    )? != 0
    {
        // Include live trees left behind by a pre-lifecycle desktop, without
        // treating idle history and imported transcripts as closed panes.
        tx.execute(
            "WITH RECURSIVE live(id) AS (
            SELECT id FROM agents WHERE state='running'
            UNION SELECT owner FROM jobs WHERE ended IS NULL
            UNION SELECT parent FROM agents JOIN live ON agents.id=live.id WHERE parent IS NOT NULL
        ) INSERT OR IGNORE INTO agent_panes(agent) SELECT id FROM live WHERE id IS NOT NULL
          AND NOT EXISTS (SELECT 1 FROM background_roots WHERE agent=live.id)",
            [],
        )?;
    }
    // Only the transition from open to closed starts a timer. Replaying a
    // snapshot after reconnect must never extend the grace period.
    tx.execute(
        "UPDATE agent_panes SET deadline=?
        WHERE deadline IS NULL AND agent NOT IN (SELECT value FROM json_each(?))",
        (now() + UNDO_MS, &snapshot),
    )?;
    tx.execute(
        "DELETE FROM background_roots WHERE agent IN (SELECT value FROM json_each(?))",
        [&snapshot],
    )?;
    for id in ids {
        tx.execute("INSERT OR REPLACE INTO agent_panes VALUES(?,NULL)", [id])?;
    }
    tx.execute("DELETE FROM agent_panes WHERE deadline IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM agents WHERE id=agent_panes.agent AND parent IS NULL AND state NOT IN ('killing','killed')
    )", [])?;
    tx.commit()?;
    daemon::dispatch();
    Ok(true.into())
}

/// The phone can close a chat while no desktop is connected to report it.
pub fn close(c: &Connection, agent: &str) -> Result<()> {
    c.execute("DELETE FROM context_wakes WHERE agent=?", [agent])?;
    // Closing a subagent only hides it, as on the desktop.
    c.execute(
        "DELETE FROM agent_panes WHERE agent=?1 AND EXISTS (SELECT 1 FROM agents WHERE id=?1 AND parent IS NOT NULL)",
        [agent],
    )?;
    c.execute(
        "INSERT INTO agent_panes SELECT id,?2 FROM agents
         WHERE id=?1 AND parent IS NULL AND state NOT IN ('killing','killed')
         ON CONFLICT(agent) DO UPDATE SET deadline=excluded.deadline WHERE deadline IS NULL",
        (agent, now() + UNDO_MS),
    )?;
    Ok(())
}

pub fn reopen(c: &Connection, agent: &str) -> Result<()> {
    c.execute("INSERT OR REPLACE INTO agent_panes VALUES(?,NULL)", [agent])?;
    Ok(())
}

// A desktop spawn already has a pane but its ID isn't known to the desktop
// until delivery. Bound the lifetime even if that receipt never arrives.
pub fn spawning(c: &Connection, agent: &str) -> Result<()> {
    c.execute(
        "INSERT INTO agent_panes VALUES(?,?)",
        (agent, now() + UNDO_MS),
    )?;
    Ok(())
}

// Check before delivery, inside the send transaction. Once a message is in
// the inbox, ready() would treat it like user or scheduled work and open a tab.
pub fn dormant_root(c: &Connection, agent: &str, sender: &str) -> Result<bool> {
    Ok(c.prepare_cached(
        "SELECT 1 FROM agents WHERE id=?1 AND parent IS NULL
         AND state IN ('idle','interrupted','error')
         AND (source IS NOT NULL OR EXISTS (SELECT 1 FROM settings WHERE key='pane_lifetime'))
         AND NOT EXISTS (
             SELECT 1 FROM background_roots WHERE agent=?1 AND (
                 agents.creator=?2 OR (agents.state='idle' AND (
                     EXISTS (SELECT 1 FROM agents child WHERE child.id=?2 AND child.parent=?1)
                     OR EXISTS (SELECT 1 FROM subscriptions WHERE owner=?1 AND target=?2)
                     OR EXISTS (SELECT 1 FROM automations WHERE enabled=1 AND next IS NOT NULL
                         AND (owner=?1 OR target=?1))
                     OR EXISTS (SELECT 1 FROM jobs WHERE owner=?1 AND state IN ('starting','running')
                         AND ended IS NULL AND stop_requested=0)
                     OR EXISTS (SELECT 1 FROM inbox i JOIN events e ON e.seq=i.seq
                         WHERE i.agent=?2 AND i.state IN ('running','done')
                         AND json_extract(e.data,'$.sender')=?1)
                 ))
             )
         )
         AND NOT EXISTS (SELECT 1 FROM agent_panes WHERE agent=?1 AND deadline IS NULL)
         AND NOT EXISTS (SELECT 1 FROM inbox WHERE agent=?1 AND state IN ('running','pending'))
         AND NOT EXISTS (SELECT 1 FROM placements p,json_each(p.data,'$.agents') j WHERE j.value=?1)"
    )?.exists([agent, sender])?)
}

// A background root only becomes pane-owned once the desktop actually opens it.
pub fn ready(c: &Connection, agent: &str) -> Result<bool> {
    if !c
        .prepare_cached(
            "SELECT 1 FROM agents WHERE id=?1 AND parent IS NULL
        AND EXISTS(SELECT 1 FROM settings WHERE key='pane_lifetime')
        AND NOT EXISTS(SELECT 1 FROM background_roots WHERE agent=?1)
        AND NOT EXISTS(SELECT 1 FROM agent_panes WHERE agent=?1)",
        )?
        .exists([agent])?
    {
        return Ok(true);
    }
    c.execute("INSERT INTO placements(data) SELECT json_object('agents',json_array(id),'tab',title,'cwd',cwd)
        FROM agents WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM import_moves WHERE agent=?1 AND acked=0)
        AND NOT EXISTS (SELECT 1 FROM placements p,json_each(p.data,'$.agents') j WHERE j.value=?1)", [agent])?;
    Ok(false)
}

pub fn expire(c: &mut Connection) -> Result<()> {
    let time = now();
    if !c
        .prepare_cached("SELECT 1 FROM agent_panes WHERE deadline<=?")?
        .exists([time])?
    {
        return Ok(());
    }
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let expired = tx
        .prepare("DELETE FROM agent_panes WHERE deadline<=? RETURNING agent")?
        .query_map([time], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut killed = vec![];
    for id in expired {
        if tx.prepare_cached("SELECT 1 FROM agents WHERE id=? AND parent IS NULL AND state NOT IN ('killing','killed')")?.exists([&id])? {
            killed.extend(agents::kill(
                &tx,
                &id,
                "its desktop tab was closed and not reopened within 30 seconds",
                None,
            )?);
        }
    }
    tx.commit()?;
    agents::finish_kill(c, &killed)
}
