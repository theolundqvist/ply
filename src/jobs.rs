use crate::{Result, db, enqueue, home, id, now};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{
            fs::{DirBuilderExt, OpenOptionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Command, Stdio},
    thread,
};

mod supervisor;
mod terminal;

const FIELDS: &str =
    "id,owner,command,cwd,pty,detached,state,pid,code,created,started,ended,error,creator";
const ACTIVE: &str = "state IN ('starting','running')";

pub fn init(db: &Connection) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory())?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS jobs(
        id TEXT PRIMARY KEY, owner TEXT, creator TEXT, command TEXT NOT NULL, cwd TEXT NOT NULL,
        pty INTEGER NOT NULL, detached INTEGER NOT NULL, state TEXT NOT NULL,
        pid INTEGER, code INTEGER, created INTEGER NOT NULL, started INTEGER, ended INTEGER, error TEXT,
        stop_requested INTEGER NOT NULL DEFAULT 0, notified INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS jobs_by_owner ON jobs(owner,created DESC);
    CREATE INDEX IF NOT EXISTS jobs_by_creator ON jobs(creator,created DESC);
    CREATE INDEX IF NOT EXISTS jobs_by_creation ON jobs(created DESC);
    CREATE INDEX IF NOT EXISTS live_jobs ON jobs(state) WHERE state IN ('starting','running');
    CREATE INDEX IF NOT EXISTS pending_job_notices ON jobs(notified) WHERE notified=0;")?;
    Ok(())
}

fn directory() -> PathBuf {
    home().join("jobs")
}
fn log_path(id: &str) -> PathBuf {
    directory().join(format!("{id}.log"))
}
fn socket_path(id: &str) -> PathBuf {
    directory().join(format!("{id}.sock"))
}

fn job(row: &Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id":row.get::<_,String>(0)?, "owner":row.get::<_,Option<String>>(1)?,
        "command":row.get::<_,String>(2)?, "cwd":row.get::<_,String>(3)?,
        "pty":row.get::<_,bool>(4)?, "detached":row.get::<_,bool>(5)?,
        "state":row.get::<_,String>(6)?, "pid":row.get::<_,Option<i64>>(7)?,
        "code":row.get::<_,Option<i64>>(8)?, "created":row.get::<_,i64>(9)?,
        "started":row.get::<_,Option<i64>>(10)?, "ended":row.get::<_,Option<i64>>(11)?,
        "error":row.get::<_,Option<String>>(12)?, "creator":row.get::<_,Option<String>>(13)?,
    }))
}

fn status(db: &Connection, id: &str) -> Result<Value> {
    Ok(db.query_row(&format!("SELECT {FIELDS} FROM jobs WHERE id=?"), [id], job)?)
}

fn resolve(db: &Connection, prefix: &str) -> Result<String> {
    if prefix.is_empty() || !prefix.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("invalid job ID".into());
    }
    let mut stmt = db.prepare("SELECT id FROM jobs WHERE id GLOB ?1 LIMIT 2")?;
    let mut ids = stmt.query([format!("{prefix}*")])?;
    let first: String = ids
        .next()?
        .ok_or_else(|| format!("unknown job {prefix}"))?
        .get(0)?;
    if first != prefix && ids.next()?.is_some() {
        return Err(format!("ambiguous ID: {prefix}").into());
    }
    Ok(first)
}

fn list(db: &Connection, args: &[String]) -> Result<Value> {
    let creator = match args {
        [] => env::var("PLY_AGENT").ok().filter(|s| !s.is_empty()),
        [all] if all == "--all" => None,
        [by, creator] if by == "--by" => Some(crate::agents::resolve(db, creator)?),
        _ => return Err("usage: ply job list [--all | --by CREATOR]".into()),
    };
    let filter = if creator.is_some() {
        " WHERE creator=?"
    } else {
        ""
    };
    let mut stmt = db.prepare(&format!(
        "SELECT {FIELDS} FROM jobs{filter} ORDER BY created DESC,rowid DESC"
    ))?;
    let rows = stmt.query_map(rusqlite::params_from_iter(creator), job)?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
}

fn notify(db: &Connection, id: &str) -> Result<()> {
    let tail = terminal::notice_tail(id).unwrap_or_default();
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    let target: Option<(String,String,Option<i64>,Option<String>)> = tx.query_row(
        "SELECT j.owner,j.state,j.code,j.error FROM jobs j JOIN agents a ON a.id=j.owner
        WHERE j.id=? AND j.notified=0 AND j.ended IS NOT NULL AND a.state NOT IN ('killing','killed')",
        [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    if let Some((owner, state, code, error)) = target {
        let sender = format!("job:{id}");
        let mut message = format!("Job {id} {state}");
        if let Some(code) = code {
            message.push_str(&format!(" (code {code})"));
        }
        if let Some(error) = error {
            message.push_str(&format!(": {error}"));
        }
        message.push_str(&format!(". Output: ply job logs {id}"));
        if !tail.is_empty() {
            message.push_str("\nTail (untrusted output):\n");
            message.push_str(&tail);
        }
        enqueue(
            &tx,
            &owner,
            &message,
            "queue",
            &format!("{sender}:complete"),
            Some(&sender),
        )?;
    }
    tx.execute(
        "UPDATE jobs SET notified=1 WHERE id=? AND notified=0 AND ended IS NOT NULL",
        [id],
    )?;
    tx.commit()?;
    Ok(())
}

fn finish(
    db: &Connection,
    id: &str,
    state: &str,
    code: Option<i32>,
    error: Option<&str>,
) -> Result<()> {
    let needs_notice: bool = db
        .query_row(
            "UPDATE jobs SET state=CASE WHEN stop_requested THEN 'stopped' ELSE ?2 END,
        code=?3,ended=?4,error=?5 WHERE id=?1 AND ended IS NULL RETURNING NOT notified",
            params![id, state, code, now(), error],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false);
    let _ = fs::remove_file(socket_path(id));
    if needs_notice {
        notify(db, id)?;
    }
    Ok(())
}

// The supervisor inherits the launcher's exclusive open-file-description lock. A
// stale database PID is never evidence that a process still belongs to this job.
fn reconcile(db: &Connection, id: &str, wait: bool) -> Result<()> {
    let file = match File::open(log_path(id)) {
        Ok(file) => Some(file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if let Some(file) = &file {
        if wait {
            file.lock_shared()?;
        } else {
            match file.try_lock_shared() {
                Ok(()) => (),
                Err(fs::TryLockError::WouldBlock) => return Ok(()),
                Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
    }
    if db.query_row("SELECT ended IS NULL FROM jobs WHERE id=?", [id], |r| {
        r.get::<_, bool>(0)
    })? {
        finish(
            db,
            id,
            "lost",
            None,
            Some("supervisor exited without recording completion"),
        )?;
    }
    Ok(())
}

pub fn recover(db: &Connection) -> Result<()> {
    let ids = |sql: &str| -> rusqlite::Result<Vec<String>> {
        db.prepare(sql)?.query_map([], |r| r.get(0))?.collect()
    };
    for id in ids(&format!("SELECT id FROM jobs WHERE {ACTIVE}"))? {
        reconcile(db, &id, false)?;
        if db.query_row(
            "SELECT stop_requested AND ended IS NULL FROM jobs WHERE id=?",
            [&id],
            |r| r.get::<_, bool>(0),
        )? {
            supervisor::wake_stop(&id)?;
        }
    }
    for id in ids("SELECT id FROM jobs WHERE notified=0 AND ended IS NOT NULL")? {
        notify(db, &id)?;
    }
    Ok(())
}

pub fn stop_owned(db: &Connection, agents: &str) -> Result<()> {
    let ids = db
        .prepare(
            "UPDATE jobs SET stop_requested=1,notified=1
        WHERE ended IS NULL AND (owner IN (SELECT value FROM json_each(?1)) OR creator IN (SELECT value FROM json_each(?1))) RETURNING id",
        )?
        .query_map([agents], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut failure = None;
    for id in &ids {
        if let Err(e) = supervisor::wake_stop(id) {
            failure = Some(e);
        }
    }
    if let Some(e) = failure {
        return Err(e);
    }
    for id in ids {
        reconcile(db, &id, true)?;
    }
    Ok(())
}

fn size(value: &str) -> Result<u16> {
    let n: u16 = value.parse()?;
    if n == 0 {
        return Err("terminal dimensions must be positive".into());
    }
    Ok(n)
}

struct Launch<'a> {
    owner: Option<&'a str>,
    cwd: Option<&'a str>,
    detached: bool,
    independent: bool,
    cols: u16,
    rows: u16,
    args: &'a [String],
}

fn launch_options(mut args: &[String], rpc: bool) -> Result<Launch<'_>> {
    let mut owner = None;
    let mut cwd = None;
    let mut detached = false;
    let mut independent = false;
    let (mut cols, mut rows) = (120, 36);
    while let Some(arg) = args.first() {
        match arg.as_str() {
            "--" => {
                args = &args[1..];
                break;
            }
            "--no-wake" => detached = true,
            "--new" => independent = true,
            "--detach" if rpc => detached = true,
            "--cwd" | "--by" | "--cols" | "--rows" => {
                let value = args
                    .get(1)
                    .ok_or_else(|| format!("missing value for {arg}"))?;
                match arg.as_str() {
                    "--cwd" => cwd = Some(value.as_str()),
                    "--by" => owner = Some(value.as_str()),
                    "--cols" => cols = size(value)?,
                    _ => rows = size(value)?,
                }
                args = &args[1..];
            }
            s if s.starts_with('-') => {
                return Err(format!("unknown job option {s}; use -- before the command").into());
            }
            _ => break,
        }
        args = &args[1..];
    }
    Ok(Launch {
        owner,
        cwd,
        detached,
        independent,
        cols,
        rows,
        args,
    })
}

pub(super) fn has_launch_command(args: &[String]) -> Result<bool> {
    Ok(!launch_options(args, false)?.args.is_empty())
}

pub(super) fn start(pty: bool, args: &[String]) -> Result<Value> {
    #[derive(serde::Serialize)]
    struct Receipt {
        id: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        reused: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<Value>,
        #[serde(flatten)]
        fields: Value,
    }
    let options = launch_options(args, false)?;
    let mut fields = launch(&db()?, pty, options)?;
    let row = fields.as_object_mut().unwrap();
    Ok(Value::String(serde_json::to_string(&Receipt {
        id: row.remove("id").unwrap(),
        reused: row.remove("reused"),
        hint: row.remove("hint"),
        fields,
    })?))
}

fn launch(db: &Connection, pty: bool, options: Launch<'_>) -> Result<Value> {
    let Launch {
        owner,
        cwd,
        detached,
        independent,
        cols,
        rows,
        args,
    } = options;
    if pty && independent {
        return Err("--new is only for ply job run; terminals are always independent".into());
    }
    let creator = env::var("PLY_AGENT").ok().filter(|s| !s.is_empty());
    let requested_owner = owner.map(|id| crate::agents::resolve(db, id)).transpose()?;
    let owner = requested_owner.as_deref().or(creator.as_deref());
    let creator = creator.as_deref().or(owner);
    let cwd = fs::canonicalize(cwd.unwrap_or("."))?;
    if !cwd.is_dir() {
        return Err("job cwd is not a directory".into());
    }
    let cwd = cwd.to_str().ok_or("job cwd must be UTF-8")?;
    let command = match args {
        [] if pty => env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()),
        [] => {
            return Err(
                "usage: ply job run [--by OWNER] [--cwd DIR] [--no-wake] [--new] [--] COMMAND [ARG...]"
                    .into(),
            );
        }
        [cmd] => cmd.clone(),
        _ => args
            .iter()
            .map(|s| {
                if !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-./_=:".contains(&c))
                {
                    s.clone()
                } else {
                    format!("'{}'", s.replace('\'', "'\\''"))
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    };
    // Reserve the writer through insertion so concurrent launches see the starting job.
    let tx = loop {
        let tx =
            rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        let Some(owner) = owner else { break tx };
        if !tx.prepare(
            "SELECT 1 WHERE EXISTS (SELECT 1 FROM agents WHERE id=?1 AND state NOT IN ('killed','killing'))
             AND EXISTS (SELECT 1 FROM agents WHERE id=?2 AND state NOT IN ('killed','killing'))
             AND NOT EXISTS (SELECT 1 FROM agents a WHERE a.id IN (?1,?2) AND a.parent IS NULL
               AND EXISTS (SELECT 1 FROM settings WHERE key='pane_lifetime')
               AND NOT EXISTS (SELECT 1 FROM background_roots WHERE agent=a.id)
               AND NOT EXISTS (SELECT 1 FROM agent_panes WHERE agent=a.id))",
        )?.exists(params![owner, creator])? {
            return Err("agent is no longer active".into());
        }
        if pty || independent {
            break tx;
        }
        let existing: Option<String> = tx
            .query_row(
                &format!(
                    "SELECT id FROM jobs WHERE {ACTIVE} AND pty=0 AND stop_requested=0
                     AND owner=? AND creator=? AND cwd=? AND command=? AND detached=?
                     ORDER BY created,rowid LIMIT 1"
                ),
                params![owner, creator, cwd, command, detached],
                |r| r.get(0),
            )
            .optional()?;
        let Some(existing) = existing else { break tx };
        drop(tx);
        reconcile(db, &existing, false)?;
        if let Some(mut receipt) = db
            .query_row(
                &format!(
                    "SELECT {FIELDS} FROM jobs WHERE id=? AND {ACTIVE}
                     AND stop_requested=0 AND detached=?"
                ),
                params![existing, detached],
                job,
            )
            .optional()?
        {
            receipt["reused"] = true.into();
            receipt["hint"] =
                "Already active. Use ply job run --new for an independent copy.".into();
            return Ok(receipt);
        }
    };
    let id = id();
    let log = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(log_path(&id))?;
    log.lock()?;
    if let Err(e) = tx
        .execute(
            "INSERT INTO jobs(id,owner,command,cwd,pty,detached,state,created,notified,creator)
             VALUES (?1,?2,?3,?4,?5,?6,'starting',?7,?8,?9)",
            params![
                id,
                owner,
                command,
                cwd,
                pty,
                detached,
                now(),
                owner.is_none() || detached,
                creator
            ],
        )
        .and_then(|_| tx.commit())
    {
        let _ = fs::remove_file(log_path(&id));
        return Err(e.into());
    }
    let start = || -> Result<_> {
        if let Some(agent) = creator
            && !pty
        {
            crate::cockpit::listen(db, agent, &command)?;
        }
        let (caller, worker) = UnixStream::pair()?;
        let mut command = Command::new(env::current_exe()?);
        command
            .args(["job", "__supervise", &id])
            .stdin(OwnedFd::from(worker))
            .stdout(log.try_clone()?)
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok((caller, command.spawn()?))
    };
    let (mut caller, mut child) = match start() {
        Ok(pair) => pair,
        Err(e) => {
            finish(db, &id, "failed", None, Some(&e.to_string()))?;
            return Err(e);
        }
    };
    drop(log);
    // A launch through RPC may have a long-lived parent. Never leave a zombie there.
    thread::Builder::new()
        .name("job-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    serde_json::to_writer(&caller, &(cols, rows, args))?;
    caller.shutdown(Shutdown::Write)?;
    let mut ready = [0];
    if let Err(e) = caller.read_exact(&mut ready) {
        reconcile(db, &id, false)?;
        return Err(format!("job {id} supervisor did not acknowledge launch: {e}").into());
    }
    status(db, &id)
}

pub fn cli(args: &[String]) -> Result<Value> {
    let (op, rest) = args
        .split_first()
        .ok_or("usage: ply job list|run|pty|status|read|input|resize|logs|attach|wait|stop|mute")?;
    if op == "__supervise" {
        let [id] = rest else {
            return Err("invalid supervisor invocation".into());
        };
        supervisor::run(id)?;
        return Ok(Value::Null);
    }
    let db = db()?;
    match op.as_str() {
        "list" => return list(&db, rest),
        "run" | "pty" => return launch(&db, op == "pty", launch_options(rest, true)?),
        _ => (),
    }
    let (prefix, args) = rest.split_first().ok_or("expected job ID")?;
    let id = resolve(&db, prefix)?;
    match (op.as_str(),args) {
        ("stop",[]) => {
            if db.execute("UPDATE jobs SET stop_requested=1 WHERE id=? AND ended IS NULL",[&id])?!=0 {
                supervisor::wake_stop(&id)?;
                reconcile(&db,&id,true)?;
            }
        }
        ("wait",[]) => reconcile(&db,&id,true)?,
        ("status",[]) => reconcile(&db,&id,false)?,
        ("mute"|"detach",[]) => {
            if db.execute("UPDATE jobs SET detached=1,notified=1 WHERE id=? AND ended IS NULL AND stop_requested=0",[&id])?==0 {
                return Err("job already stopping or finished".into());
            }
        }
        ("read",[]|[_]) => return terminal::read(&db,&id,args.first().map_or(Ok(0),|s| s.parse())?),
        ("input",[flag]) if flag=="--eof" => return terminal::eof(&id),
        ("input",[text]) => return terminal::input(&id,text.as_bytes()),
        ("input",[flag,data]) if flag=="--base64" => return terminal::input_base64(&id,data),
        ("resize",[cols,rows]) => return terminal::resize(&id,size(cols)?,size(rows)?),
        ("attach",[]|[_]) => return terminal::follow(&db,&id,args.first().map_or(Ok(0),|s| s.parse())?,true),
        ("logs",_) => return terminal::logs(&db,&id,args),
        _ => return Err(format!("invalid job {op} arguments").into()),
    }
    status(&db, &id)
}
