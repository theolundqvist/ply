mod agents;
mod catalog;
mod cockpit;
mod commands;
mod costs;
mod daemon;
mod desktop;
mod filters;
#[path = "../shared/telemetry.rs"]
mod telemetry;
use ply::{Result, hub, id};
mod import;
mod jobs;
mod lifetime;
mod media;
mod panes;
#[cfg(feature = "plugins")]
mod plugins;
mod process_group;
mod projects;
mod provider;
mod quota;
#[allow(dead_code)] // Some page variants are only constructed on the desktop.
#[path = "../shared/commands.rs"]
mod registry;
mod runtime;
mod schedule;
mod states;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, symlink},
        net::UnixStream,
    },
    path::PathBuf,
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn home() -> PathBuf {
    static HOME: LazyLock<PathBuf> = LazyLock::new(|| {
        env::var_os("PLY_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env::var_os("HOME").expect("HOME missing")).join(".ply")
            })
    });
    HOME.clone()
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
fn db() -> Result<Connection> {
    let c = Connection::open(home().join("sessions.db"))?;
    c.busy_timeout(Duration::from_secs(10))?;
    c.execute_batch("PRAGMA foreign_keys=ON;PRAGMA synchronous=FULL;PRAGMA temp_store=MEMORY;")?;
    Ok(c)
}
fn init() -> Result<()> {
    init_home()?;
    init_schema(&db()?)
}
fn init_home() -> Result<()> {
    let bin = home().join("bin");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&bin)?;
    let exe = env::current_exe()?;
    let legacy = bin.join("agent");
    if let Ok(target) = fs::read_link(&legacy)
        && (target == exe || fs::read_link(bin.join("ply")).as_ref().ok() == Some(&target))
    {
        fs::remove_file(legacy)?;
    }
    for name in ["ply", "ui", "context", "job", "display", "inspect", "mcp"] {
        let link = bin.join(name);
        if fs::read_link(&link).ok().as_ref() != Some(&exe) {
            if link.exists() && !link.is_symlink() {
                return Err(format!("{} already exists", link.display()).into());
            }
            let temp = bin.join(id());
            symlink(&exe, &temp)?;
            fs::rename(temp, link)?;
        }
    }
    Ok(())
}
fn init_schema(c: &Connection) -> Result<()> {
    c.execute_batch("PRAGMA journal_mode=WAL;")?;
    c.execute_batch(include_str!("schema.sql"))?;
    if !c.column_exists(None, "agents", "resolved_effort")? {
        c.execute_batch("ALTER TABLE agents ADD COLUMN resolved_effort TEXT")?;
    }
    if !c.column_exists(None, "ios_devices", "automatic")? {
        c.execute_batch("ALTER TABLE ios_devices ADD COLUMN automatic INTEGER NOT NULL DEFAULT 0; DELETE FROM ios_waits;")?;
    }
    if !c.column_exists(None, "agent_pings", "message")? {
        c.execute_batch("ALTER TABLE agent_pings ADD COLUMN message TEXT")?;
    }
    c.execute_batch(quota::SCHEMA)?;
    jobs::init(c)
}
fn emit(c: &Connection, agent: &str, kind: &str, body: &str, data: Option<&Value>) -> Result<i64> {
    let tx = if c.is_autocommit() {
        Some(rusqlite::Transaction::new_unchecked(
            c,
            rusqlite::TransactionBehavior::Immediate,
        )?)
    } else {
        None
    };
    let t = now();
    c.prepare_cached("INSERT INTO events(agent,kind,body,data,time) VALUES(?,?,?,?,?)")?
        .execute(params![agent, kind, body, data.map(Value::to_string), t])?;
    let seq = c.last_insert_rowid();
    match kind {
        "assistant" => cockpit::mention(c, agent, body)?,
        "shell" => cockpit::listen(c, agent, body)?,
        _ => (),
    }
    c.prepare_cached("UPDATE agents SET updated=? WHERE id=?")?
        .execute((t, agent))?;
    if let Some(tx) = tx {
        tx.commit()?;
        daemon::wake();
    }
    Ok(seq)
}
fn enqueue(
    c: &Connection,
    agent: &str,
    body: &str,
    mode: &str,
    key: &str,
    sender: Option<&str>,
) -> Result<i64> {
    deliver(
        c,
        agent,
        body,
        mode,
        key,
        json!({"sender":sender,"mode":mode}),
    )
}
fn deliver(
    c: &Connection,
    agent: &str,
    body: &str,
    mode: &str,
    key: &str,
    data: Value,
) -> Result<i64> {
    if !matches!(mode, "queue" | "steer" | "interrupt") || key.is_empty() {
        return Err("invalid delivery mode or key".into());
    }
    let tx = if c.is_autocommit() {
        Some(rusqlite::Transaction::new_unchecked(
            c,
            rusqlite::TransactionBehavior::Immediate,
        )?)
    } else {
        None
    };
    let encoded = data.to_string();
    if let Some((seq, same)) = c
        .query_row(
            "SELECT seq,agent=? AND body=? AND data=? FROM events WHERE key=?",
            params![agent, body, encoded, key],
            |r| Ok((r.get(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?
    {
        return if same {
            Ok(seq)
        } else {
            Err("delivery key already used for a different message".into())
        };
    }
    let t = now();
    if c.execute(
        "UPDATE agents SET updated=?,attention=0 WHERE id=? AND state NOT IN ('killed','killing')",
        (t, agent),
    )? == 0
    {
        return Err("unknown or killed agent".into());
    }
    c.execute(
        "INSERT INTO events(agent,kind,body,data,time,key) VALUES(?,'user',?,?,?,?)",
        params![agent, body, encoded, t, key],
    )?;
    let seq = c.last_insert_rowid();
    if data["sender"].is_null() {
        cockpit::mention(c, agent, body)?;
        c.execute(
            "UPDATE inbox SET state='pending' WHERE agent=? AND state='held'",
            [agent],
        )?;
    }
    c.execute(
        "INSERT INTO inbox(seq,agent,mode) VALUES(?,?,?)",
        (seq, agent, mode),
    )?;
    if let Some(tx) = tx {
        tx.commit()?;
        daemon::dispatch();
    }
    Ok(seq)
}
// A newly installed bridge can serve history while the previous daemon drains active turns.
fn transcript_fallback(request: &Value, response: &Value) -> Option<Result<Value>> {
    if request["op"] != "transcript" || response["error"] != "unknown operation: transcript" {
        return None;
    }
    Some((|| {
        let db = Connection::open_with_flags(
            home().join("sessions.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        desktop::transcript(&db, request)
    })())
}

fn connect_bridge() -> io::Result<UnixStream> {
    use std::process::{Command, Stdio};

    let path = home().join("server.sock");
    let unavailable = |e: &io::Error| {
        matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
    };
    match UnixStream::connect(&path) {
        Err(e) if unavailable(&e) && env::var_os("PLY_HOME").is_none() => {}
        result => return result,
    }

    // The desktop reconnects by launching a fresh bridge. Ask the service
    // manager to start its existing unit, never replace a running daemon or
    // override a pending stop/restart. Don't consume bridge input or stdout.
    let mut ctl = Command::new("systemctl");
    let uid = unsafe { libc::geteuid() };
    if uid != 0 {
        ctl.arg("--user");
        if env::var_os("XDG_RUNTIME_DIR").is_none() {
            ctl.env("XDG_RUNTIME_DIR", format!("/run/user/{uid}"));
        }
    }
    let status = ctl
        .args(["--no-block", "--job-mode=fail", "start", "ply.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other("Could not start ply.service"));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match UnixStream::connect(&path) {
            Err(e) if unavailable(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

fn rpc(request: &Value) -> Result<Value> {
    let mut s = UnixStream::connect(home().join("server.sock"))
        .map_err(|e| format!("Ply daemon: {e}; start with ply serve"))?;
    let mut bytes = serde_json::to_vec(request)?;
    bytes.push(b'\n');
    s.write_all(&bytes)?;
    let mut reply = String::new();
    BufReader::new(s).read_line(&mut reply)?;
    let mut v: Value = serde_json::from_str(&reply)?;
    if let Some(e) = v["error"].as_str() {
        return transcript_fallback(request, &v).unwrap_or_else(|| Err(e.to_owned().into()));
    }
    Ok(v["ok"].take())
}
fn snapshot(path: &std::path::Path, mime: &str) -> Result<Value> {
    let dir = home().join("media");
    fs::create_dir_all(&dir)?;
    let mut dest = dir.join(id());
    if let Some(ext) = path.extension() {
        dest.set_extension(ext);
    }
    fs::copy(path, &dest)?;
    let mut item = json!({"path":dest,"source":path,"mime":mime});
    media::add_dimensions(&mut item);
    Ok(item)
}
fn publish_media(item: &Value) -> Result<()> {
    if let Some(out) = env::var_os("PLY_DISPLAY_FILE") {
        let mut file = fs::OpenOptions::new().append(true).create(true).open(out)?;
        file.write_all(format!("{item}\n").as_bytes())?;
    } else if let Ok(agent) = env::var("PLY_AGENT") {
        emit(&db()?, &agent, "media", "", Some(item))?;
    }
    Ok(())
}

const INSPECT_HELP: &str = "inspect IMAGE...   Read PNG, JPEG, GIF or WebP pixels into the model only. Nothing is posted to chat.";
const DISPLAY_HELP: &str = r#"display FILE...          Show files to the user only. Use inspect IMAGE... to read pixels yourself.
display --table FILE...   One native image or file per column, with filename headers.
display --table JSON|-    Text headers, then equal-width rows of text or {"file":"path"} cells. Use - for stdin.
Example: display --table '[["Case","Before","After"],["Map",{"file":"old.png"},{"file":"new.png"}]]'
Each file opens separately. Tables go to chat; only row and file counts are returned."#;

fn artifact_file(arg: &str) -> Result<PathBuf> {
    let path = fs::canonicalize(arg)?;
    if !path.is_file() {
        return Err(format!("expected a file: {arg}").into());
    }
    Ok(path)
}

fn inspect_images(args: &[String]) -> Result<Value> {
    if matches!(args,[flag] if matches!(flag.as_str(),"--help"|"-h")) {
        return Ok(INSPECT_HELP.into());
    }
    if args.is_empty() {
        return Err(INSPECT_HELP.into());
    }
    let out = env::var_os("PLY_INSPECT_FILE").ok_or(
        "inspect requires a Ply Bash tool call. In Antigravity, use the native image reader.",
    )?;
    let paths = args
        .iter()
        .map(|arg| {
            let path = artifact_file(arg)?;
            if !runtime::image_mime(media::mime(&path)) {
                return Err(format!("Unsupported image: {arg}. {INSPECT_HELP}").into());
            }
            Ok(path)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut file = fs::OpenOptions::new().append(true).open(out)?;
    for path in paths {
        let item = snapshot(&path, media::mime(&path))?;
        file.write_all(format!("{}\n", json!({"inspect":item})).as_bytes())?;
    }
    Ok(json!({"images":args.len()}))
}

fn display(args: &[String]) -> Result<Value> {
    let table = args.first().is_some_and(|s| s == "--table");
    let inputs = &args[usize::from(table)..];
    if matches!(inputs, [flag] if matches!(flag.as_str(), "--help" | "-h")) {
        return Ok(DISPLAY_HELP.into());
    }
    if inputs.is_empty() {
        return Err(DISPLAY_HELP.into());
    }
    if table {
        let mut rows: Vec<Vec<Value>> = match inputs {
            [input] if input == "-" => serde_json::from_reader(io::stdin().lock())?,
            [input] if input.trim_start().starts_with('[') => serde_json::from_str(input)?,
            files => {
                let headers = files
                    .iter()
                    .map(|name| {
                        json!(
                            std::path::Path::new(name)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(name)
                        )
                    })
                    .collect();
                let cells = files.iter().map(|name| json!({"file": name})).collect();
                vec![headers, cells]
            }
        };
        if rows.len() < 2
            || rows[0].is_empty()
            || !rows[0].iter().all(Value::is_string)
            || rows.iter().any(|r| r.len() != rows[0].len())
        {
            return Err("Expected text headers and at least one row of the same width".into());
        }
        let mut files = Vec::new();
        for cell in rows.iter_mut().skip(1).flatten() {
            if let Some(name) = cell["file"].as_str() {
                files.push((artifact_file(name)?, cell));
            } else if !cell.is_string() {
                return Err("Expected text or a {\"file\":\"path\"} cell".into());
            }
        }
        let count = files.len();
        for (path, cell) in files {
            *cell = snapshot(&path, media::mime(&path))?;
        }
        let n = rows.len() - 1;
        publish_media(&json!({"table":rows}))?;
        return Ok(json!({"rows":n,"files":count}));
    }
    for arg in args {
        let path = artifact_file(arg)?;
        publish_media(&snapshot(&path, media::mime(&path))?)?;
    }
    Ok(json!({"files":args.len()}))
}
fn run() -> Result<Value> {
    let mut a = env::args();
    let exe = a.next().unwrap();
    let mut args: Vec<_> = a.collect();
    if let Some(name @ ("ui" | "job" | "context" | "mcp" | "display" | "inspect")) =
        exe.rsplit('/').next()
    {
        args.insert(0, name.into());
    }
    panes::normalize(&mut args)?;
    if args.first().is_some_and(|s| s == "split") {
        let direction = match args.get(1).map(String::as_str) {
            Some("right") => "--right",
            Some("down") => "--down",
            _ => return Err("expected ply split right|down [ID...] [--from ID]".into()),
        };
        args[0] = "pane".into();
        args[1] = direction.into();
    }
    let Some((op, rest)) = args.split_first() else {
        return Ok(commands::help());
    };
    let wants_help = matches!(
        rest.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    );
    match op.as_str() {
        "help" | "--help" | "-h" => match rest.first().map(String::as_str) {
            Some(
                "window" | "windows" | "layout" | "pane" | "panes" | "tab" | "tabs"
                | "split-window" | "new-window" | "join-pane" | "break-pane",
            ) => Ok(panes::help().into()),
            Some("notify") => Ok(commands::NOTIFY_HELP.into()),
            Some("spawn") => Ok(commands::SPAWN_HELP.into()),
            Some("ui") => Ok(commands::UI_HELP.into()),
            Some("view" | "revise" | "fold" | "unfold") => Ok(commands::VIEW_HELP.into()),
            Some("display") => Ok(DISPLAY_HELP.into()),
            Some("inspect") => Ok(INSPECT_HELP.into()),
            Some("filter" | "filters") => Ok(filters::HELP.into()),
            Some("project" | "projects") => Ok(projects::HELP.into()),
            Some(topic) => Ok(commands::usage(topic).unwrap_or_else(commands::help)),
            None => Ok(commands::help()),
        },
        "project" | "projects" if wants_help => Ok(projects::HELP.into()),
        "filter" | "filters" if wants_help => Ok(filters::HELP.into()),
        "tab" | "pane" if wants_help => Ok(panes::help().into()),
        "notify" if wants_help => Ok(commands::NOTIFY_HELP.into()),
        "spawn" if wants_help => Ok(commands::SPAWN_HELP.into()),
        "commands" => Ok(commands::list(rest, None)),
        "view" | "revise" | "fold" | "unfold" if wants_help => Ok(commands::VIEW_HELP.into()),
        "ui" if rest.is_empty() || wants_help => Ok(commands::UI_HELP.into()),
        "ui" if rest[0] == "commands" => {
            let prefix = if exe.rsplit('/').next() == Some("ui") {
                "ui"
            } else {
                "ply ui"
            };
            Ok(commands::list(&rest[1..], Some(prefix)))
        }
        "init" => {
            init()?;
            Ok(json!({"home":home(),"bin":home().join("bin")}))
        }
        "serve" => {
            init_home()?;
            let paths = env::var_os("PATH").unwrap_or_default();
            let path = env::join_paths(
                std::iter::once(home().join("bin")).chain(env::split_paths(&paths)),
            )?;
            // Before the first worker starts, give every descendant the same CLI and absolute state directory.
            unsafe {
                env::set_var("PATH", path);
                env::set_var("PLY_HOME", fs::canonicalize(home())?);
            }
            let _guard = telemetry::init("server", option_env!("PLY_REVISION").map(str::to_owned));
            daemon::serve()?;
            Ok(Value::Null)
        }
        "bridge" => {
            let mut socket = connect_bridge()?;
            let mut reader = BufReader::new(socket.try_clone()?);
            let mut out = io::stdout().lock();
            let mut reply = Vec::new();
            for line in io::stdin().lock().lines() {
                let mut request = line?;
                request.push('\n');
                socket.write_all(request.as_bytes())?;
                reply.clear();
                if reader.read_until(b'\n', &mut reply)? == 0 {
                    return Err("daemon disconnected".into());
                }
                if reply.starts_with(br#"{"error":"#)
                    && let Ok(q) = serde_json::from_str(&request)
                    && let Some(result) = transcript_fallback(&q, &serde_json::from_slice(&reply)?)
                {
                    writeln!(out, "{}", daemon::reply(result))?;
                } else {
                    out.write_all(&reply)?;
                }
                out.flush()?;
            }
            Ok(Value::Null)
        }
        "rpc" => rpc(&serde_json::from_str(
            rest.first().ok_or("expected JSON request")?,
        )?),
        #[cfg(not(feature = "plugins"))]
        "plugin" | "plugin-render" => Err("plugin support is disabled".into()),
        "quota" if rest.first().is_some_and(|s| s == "reset") => quota::reset(&rest[1..]),
        "states" => states::run(rest),
        "job" => jobs::cli(rest),
        "context" => runtime::context(rest),
        "shell" => runtime::shell(rest),
        "login" => {
            let [name] = rest else {
                return Err("usage: ply login claude|codex|agy".into());
            };
            match name.as_str() {
                "agy" => provider::login_agy()?,
                "claude" | "codex" => {
                    let provider = if name == "claude" {
                        "anthropic"
                    } else {
                        "openai-codex"
                    };
                    if !std::process::Command::new("omp")
                        .args(["login", provider])
                        .status()?
                        .success()
                    {
                        return Err(format!("{name} login did not complete").into());
                    }
                }
                _ => return Err("usage: ply login claude|codex|agy".into()),
            }
            db()?.execute("DELETE FROM settings WHERE key='catalog'", [])?;
            rpc(&json!({"op":"refresh-usage"}))
        }
        "mcp" => hub::cli(rest, rpc),
        "display" => display(rest),
        "inspect" => inspect_images(rest),
        "import" => {
            if !home().join("sessions.db").exists() {
                init()?;
            }
            let mut answer = import::run(rest)?;
            if let Some(Value::String(id)) = answer.get_mut("id") {
                id.truncate(agents::address(&db()?, id)?.len());
            }
            Ok(answer)
        }
        _ => {
            if matches!(rest, [flag] if matches!(flag.as_str(), "--help" | "-h"))
                && let Some(usage) = commands::usage(op)
            {
                return Ok(usage);
            }
            let mut q = json!({"op":op,"args":rest,"caller":env::var("PLY_AGENT").ok(),"cwd":env::current_dir()?});
            if op == "wait" {
                if env::var_os("PLY_JOB").is_some() {
                    q["caller"] = Value::Null;
                } else if let Ok(seq) = env::var("PLY_SHELL_SEQ") {
                    q["shell"] = seq.parse::<i64>()?.into();
                }
            }
            if matches!(
                op.as_str(),
                "spawn"
                    | "pane"
                    | "tab"
                    | "dashboard"
                    | "plugin"
                    | "send"
                    | "fork"
                    | "schedule"
                    | "compact"
            ) {
                q["key"] = id().into();
            }
            let mut answer = rpc(&q)?;
            if matches!(
                op.as_str(),
                "list"
                    | "tree"
                    | "show"
                    | "search"
                    | "spawn"
                    | "fork"
                    | "send"
                    | "watch"
                    | "stop"
                    | "resume"
            ) {
                let c = db()?;
                for row in match &mut answer {
                    Value::Array(rows) => rows.as_mut_slice(),
                    row => std::slice::from_mut(row),
                } {
                    for key in ["id", "parent", "creator", "watching", "stopping"] {
                        if let Some(Value::String(id)) = row.get_mut(key) {
                            let len = agents::address(&c, id)?.len();
                            id.truncate(len);
                        }
                    }
                }
            }
            Ok(answer)
        }
    }
}
fn main() {
    match run() {
        Ok(Value::Null) => {}
        Ok(Value::String(s)) => println!("{s}"),
        Ok(v) => println!("{v}"),
        Err(e) => {
            eprintln!("ply: {e}");
            std::process::exit(1)
        }
    }
}
