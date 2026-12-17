use super::*;
use std::os::fd::{AsRawFd, RawFd};

#[derive(Clone)]
struct Wait {
    socket: RawFd,
    caller: String,
    target: String,
    shell: Option<i64>,
}

static WAITS: Mutex<Vec<Wait>> = Mutex::new(Vec::new());

struct Registration(RawFd);

impl Drop for Registration {
    fn drop(&mut self) {
        WAITS.lock().unwrap().retain(|w| w.socket != self.0);
    }
}

fn disconnected(fd: RawFd) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events: 0,
        revents: 0,
    };
    unsafe { libc::poll(&mut poll, 1, 0) > 0 }
}

pub(crate) fn wait(
    db: &Connection,
    target: &str,
    req: &Value,
    socket: &UnixStream,
) -> Result<Value> {
    let socket = socket.as_raw_fd();
    let mut registration = None;
    loop {
        let rev = *REVISION.lock().unwrap();
        let (state, busy): (String, bool) = db.query_row(
            "SELECT state, EXISTS(SELECT 1 FROM inbox WHERE agent=?1 AND state IN ('running','pending'))
             OR EXISTS(SELECT 1 FROM model_handoffs WHERE agent=?1) FROM agents WHERE id=?1",
            [target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !busy {
            return Ok(json!({"id":target,"state":state}));
        }
        if STOP.load(Ordering::Relaxed) {
            return Err("server stopping".into());
        }
        if disconnected(socket) {
            return Err("wait interrupted".into());
        }
        if registration.is_none()
            && let Some(caller) = req["caller"].as_str()
        {
            WAITS.lock().unwrap().push(Wait {
                socket,
                caller: caller.into(),
                target: target.into(),
                shell: req["shell"].as_i64(),
            });
            registration = Some(Registration(socket));
        }
        changed(rev, Duration::from_secs(2));
    }
}

pub(crate) fn background(agent: &str, call: &str, group: i64) {
    if let Some(turn) = ACTIVE.lock().unwrap().turns.get_mut(agent) {
        turn.background.insert(call.into(), group);
    }
}

pub(crate) fn collected(agent: &str, call: &str) {
    if let Some(turn) = ACTIVE.lock().unwrap().turns.get_mut(agent) {
        turn.background.remove(call);
    }
}

fn push(activity: &mut Value, agent: &str, group: &str, item: Value) {
    let list = &mut activity[agent][group];
    if let Some(items) = list.as_array_mut() {
        items.push(item);
    } else {
        *list = Value::Array(vec![item]);
    }
}

fn tool(activity: &mut Value, agent: &str, name: &str, task: &str, started: i64) {
    if now() - started <= 5_000 {
        return;
    }
    push(
        activity,
        agent,
        "tools",
        json!({"name":name, "task":task, "started":started}),
    );
}

pub(crate) fn snapshot(db: &Connection, opened: &Value, ids: &str) -> Result<Value> {
    let mut activity = json!({});
    if opened.as_object().ok_or("expected open sessions")?.is_empty() {
        return Ok(activity);
    }
    let mut children = db.prepare_cached(
        "SELECT a.parent,a.id,a.model,substr(coalesce(
             CASE WHEN a.title_source='auto' AND (json_extract(m.data,'$.sender') IS NULL
                  OR json_extract(m.data,'$.sender')=a.parent) THEN nullif(m.body,'') END,a.title),1,200),
             coalesce(d.time,a.updated) started
         FROM agents a LEFT JOIN inbox i ON i.agent=a.id AND i.state='running'
         LEFT JOIN events m ON m.seq=i.seq
         LEFT JOIN events d ON d.seq=(
             SELECT t.seq FROM events t WHERE t.agent=a.id AND t.kind='delivery' AND t.seq>i.seq
             AND json_extract(t.data,'$.seq')=i.seq ORDER BY t.seq LIMIT 1)
         WHERE a.parent IN (SELECT key FROM json_each(?)) AND a.source IS NULL AND a.state='running'
         ORDER BY started,a.id",
    )?;
    let mut rows = children.query([ids])?;
    while let Some(row) = rows.next()? {
        let agent = row.get_ref(0)?.as_str()?;
        let id = row.get_ref(1)?.as_str()?;
        let name = catalog::short_name(row.get_ref(2)?.as_str()?);
        let task = row.get_ref(3)?.as_str()?;
        let started: i64 = row.get(4)?;
        push(
            &mut activity,
            agent,
            "subagents",
            json!({"id":id, "name":name, "task":task, "started":started}),
        );
    }
    let mut jobs = db.prepare_cached(
        "SELECT owner,substr(command,1,200),coalesce(started,created) began,pty
         FROM jobs INDEXED BY live_jobs WHERE state IN ('starting','running') AND ended IS NULL
         AND owner IN (SELECT key FROM json_each(?)) ORDER BY began,rowid",
    )?;
    let mut rows = jobs.query([ids])?;
    while let Some(row) = rows.next()? {
        let name = if row.get::<_, bool>(3)? { "PTY" } else { "Job" };
        tool(
            &mut activity,
            row.get_ref(0)?.as_str()?,
            name,
            row.get_ref(1)?.as_str()?,
            row.get(2)?,
        );
    }
    shells(db, opened, &mut activity)?;
    Ok(activity)
}

fn shells(db: &Connection, opened: &Value, activity: &mut Value) -> Result<()> {
    let waits = WAITS
        .lock()
        .unwrap()
        .iter()
        .filter(|w| opened.get(&w.caller).is_some() && !disconnected(w.socket))
        .cloned()
        .collect::<Vec<_>>();
    let background = {
        let active = ACTIVE.lock().unwrap();
        active
            .turns
            .iter()
            .filter(|(id, t)| !t.background.is_empty() && opened.get(*id).is_some())
            .map(|(id, t)| (id.clone(), t.background.clone()))
            .collect::<HashMap<_, _>>()
    };
    if waits.is_empty() && background.is_empty() {
        return Ok(());
    }
    let mut commands = db.prepare_cached(
        "SELECT e.seq,json_extract(e.data,'$.id'),e.time,substr(e.body,1,200)
         FROM events e WHERE e.agent=?1 AND e.seq>?2 AND e.kind='shell'
           AND NOT EXISTS(SELECT 1 FROM events f WHERE f.agent=?1 AND f.kind IN ('shell_end','tool_result')
             AND coalesce(json_extract(f.data,'$.toolCallId'),json_extract(f.data,'$.id'))=json_extract(e.data,'$.id')
             AND json_extract(f.data,'$.index')=json_extract(e.data,'$.index') AND f.seq>e.seq)
         ORDER BY e.seq",
    )?;
    for agent in opened.as_object().unwrap().keys() {
        let calls = background.get(agent);
        let waiting = waits.iter().any(|w| w.caller == *agent);
        if calls.is_none() && !waiting {
            continue;
        }
        let foreground = db
            .prepare_cached(
                "SELECT max(coalesce((SELECT max(seq) FROM events WHERE agent=?1 AND kind='delivery'),0),
                            coalesce((SELECT max(seq) FROM events WHERE agent=?1 AND kind='assistant'),0))
                 FROM agents WHERE id=?1 AND state='running'",
            )?
            .query_row([agent], |r| r.get::<_, i64>(0))
            .optional()?;
        let Some(foreground) = foreground else {
            continue;
        };
        let after = calls
            .and_then(|m| m.values().min())
            .copied()
            .unwrap_or(foreground);
        let mut rows = commands.query((agent, after))?;
        let mut shells = Vec::new();
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let call = row.get_ref(1)?.as_str()?;
            if calls.is_some_and(|m| m.contains_key(call)) {
                let task = row.get_ref(3)?.as_str()?;
                tool(activity, agent, "Shell", task, row.get(2)?);
            } else if seq > foreground {
                shells.push(seq);
            }
        }
        if !waiting {
            continue;
        }
        // A steer can leave an older wait alive while the parent is doing other work.
        let mut names = Vec::new();
        let mut covered = Vec::new();
        for child in activity[agent]["subagents"].as_array().into_iter().flatten() {
            let mut matched = false;
            for w in waits
                .iter()
                .filter(|w| w.caller == *agent && child["id"] == w.target)
            {
                if let Some(seq) = w.shell {
                    if !shells.contains(&seq) {
                        continue;
                    }
                    covered.push(seq);
                } else if !shells.is_empty() {
                    continue;
                }
                matched = true;
            }
            if matched {
                names.push(child["name"].clone());
            }
        }
        if !names.is_empty() && shells.iter().all(|seq| covered.contains(seq)) {
            activity[agent]["waiting_for"] = Value::Array(names);
        }
    }
    Ok(())
}
