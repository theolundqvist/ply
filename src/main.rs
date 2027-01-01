mod agents;
mod catalog;
mod cockpit;
mod commands;
mod costs;
mod daemon;
mod desktop;
mod file_requests;
mod filters;
#[path = "../shared/telemetry.rs"]
mod telemetry;
use ply::{Result, hub, id};
mod import;
mod jobs;
mod lifetime;
mod local;
mod media;
mod metrics;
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
mod tunnel;
mod workdir;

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

fn user_home() -> Result<String> {
    Ok(env::var("HOME")?)
}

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
    c.busy_handler(Some(daemon::wait_for_writer))?;
    c.execute_batch("PRAGMA foreign_keys=ON;PRAGMA synchronous=FULL;PRAGMA temp_store=MEMORY;")?;
    metrics::watch(&c);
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
    let link = bin.join("ply");
    let previous = fs::read_link(&link).ok();
    if previous.is_none() && link.exists() {
        return Err(format!("{} already exists", link.display()).into());
    }
    for name in ["agent", "ui", "context", "job", "display", "inspect", "mcp"] {
        let legacy = bin.join(name);
        if let Ok(target) = fs::read_link(&legacy)
            && (target == exe || previous.as_ref() == Some(&target))
        {
            fs::remove_file(legacy)?;
        }
    }
    if previous.as_ref() != Some(&exe) {
        let temp = bin.join(id());
        symlink(&exe, &temp)?;
        fs::rename(temp, link)?;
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
    jobs::ensure_directory()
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
        "UPDATE agents SET updated=?,attention=attention AND ? WHERE id=? AND state NOT IN ('killed','killing')",
        (t, !data["sender"].is_null() || !data["compact"].is_null(), agent),
    )? == 0
    {
        return Err("unknown or killed agent".into());
    }
    c.execute(
        "INSERT INTO events(agent,kind,body,data,time,key) VALUES(?,'user',?,?,?,?)",
        params![agent, body, encoded, t, key],
    )?;
    let seq = c.last_insert_rowid();
    daemon::cancel_cleanup(agent);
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
        Err(e)
            if cfg!(target_os = "linux")
                && unavailable(&e)
                && env::var_os("PLY_HOME").is_none() => {}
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

const INSPECT_HELP: &str = "ply file inspect IMAGE...   Read PNG, JPEG, GIF or WebP pixels into the model only. Nothing is posted to chat.";
const DISPLAY_HELP: &str = r#"ply file display FILE...          Show files to the user only. Use ply file inspect IMAGE... to read pixels yourself.
ply file display --table FILE...   One native image or file per column, with filename headers.
ply file display --table JSON|-    Text headers, then equal-width rows of text or {"file":"path"} cells. Use - for stdin.
Example: ply file display --table '[["Case","Before","After"],["Map",{"file":"old.png"},{"file":"new.png"}]]'
Each file opens separately. Tables go to chat; only row and file counts are returned."#;

fn artifact_file(arg: &str) -> Result<PathBuf> {
    let path = fs::canonicalize(arg)?;
    if !path.is_file() {
        return Err(format!("expected a file: {arg}").into());
    }
    Ok(path)
}

fn inspect_images(args: &[String]) -> Result<Value> {
    if args.is_empty() {
        return Err(INSPECT_HELP.into());
    }
    let out = env::var_os("PLY_INSPECT_FILE").ok_or(
        "ply file inspect requires a Ply Bash tool call. In Antigravity, use the native image reader.",
    )?;
    let paths = args
        .iter()
        .map(|arg| {
            let path = artifact_file(arg)?;
            let mime = media::image_file(&path)?;
            Ok((path, mime))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut file = fs::OpenOptions::new().append(true).open(out)?;
    for (path, mime) in paths {
        let item = snapshot(&path, mime)?;
        file.write_all(format!("{}\n", json!({"inspect":item})).as_bytes())?;
    }
    Ok(json!({"images":args.len()}))
}

fn display(args: &[String]) -> Result<Value> {
    let table = args.first().is_some_and(|s| s == "--table");
    let inputs = &args[usize::from(table)..];
    if table && matches!(inputs, [flag] if flag == "-h") {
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

fn usage(cmd: &registry::HostCommand) -> Value {
    match cmd.name {
        "ply agent spawn" => commands::SPAWN_HELP.into(),
        "ply ui view" => commands::VIEW_HELP.into(),
        "ply ui notify" => commands::NOTIFY_HELP.into(),
        "ply ui filter" => filters::HELP.into(),
        "ply ui project" => projects::HELP.into(),
        "ply ui tab" | "ply ui tabs" | "ply ui split" | "ply ui open" | "ply break-pane"
        | "ply join-pane" | "ply new-window" | "ply split-window" => panes::help().into(),
        "ply file display" => DISPLAY_HELP.into(),
        "ply file inspect" => INSPECT_HELP.into(),
        "ply file request" => file_requests::HELP.into(),
        _ => format!("{} {}", cmd.name, cmd.usage).into(),
    }
}

fn wants_help(cmd: &registry::HostCommand, args: &[String]) -> Result<bool> {
    if let Some(flag) = args.first()
        && (flag == "-h" && !matches!(cmd.name, "ply join-pane" | "ply split-window")
            || flag == "help" && matches!(cmd.name, "ply agent spawn" | "ply ui run"))
    {
        return Ok(true);
    }
    let Some(i) = args
        .iter()
        .take_while(|s| *s != "--")
        .position(|s| s == "--help")
    else {
        return Ok(false);
    };
    if matches!(cmd.name, "ply job run" | "ply job pty") && jobs::has_launch_command(&args[..i])? {
        return Ok(false);
    }
    if i + 1 != args.len() {
        return Err("Expected ply --help [GROUP] [QUERY | --all]".into());
    }
    Ok(true)
}

fn run() -> Result<Value> {
    let mut args: Vec<_> = env::args().skip(1).collect();
    let Some((name, tail)) = args.split_first() else {
        return commands::help(None, &[]);
    };
    let name = name.as_str();
    if matches!(name, "help" | "--help" | "-h") {
        if let [group, verb] = tail
            && let Some(cmd) = commands::command(Some(group), verb)
        {
            return Ok(usage(cmd));
        }
        return match tail {
            [flag] if name == "help" && matches!(flag.as_str(), "--help" | "-h") => {
                commands::help(None, &[])
            }
            [scope, query @ ..] if commands::group(scope) || scope == "host" => {
                commands::help(Some(scope), query)
            }
            _ => commands::help(None, tail),
        };
    }
    if !commands::group(name) {
        let cmd = if name == "quota" && tail.first().is_some_and(|s| s == "reset") {
            commands::command(Some(name), "reset")
        } else {
            commands::command(None, name)
        }
        .ok_or_else(|| format!("Unknown command: {name}. See ply --help"))?;
        if wants_help(cmd, tail)? {
            return Ok(usage(cmd));
        }
        panes::normalize(&mut args)?;
        return execute(&args[0], &args[1..]);
    }
    let Some((verb, rest)) = tail.split_first() else {
        return commands::help(Some(name), &[]);
    };
    let verb = verb.as_str();
    if matches!(verb, "help" | "-h" | "--help") {
        return commands::help(Some(name), rest);
    }
    if name == "job" && verb == "__supervise" {
        return jobs::cli(tail);
    }
    let cmd = commands::command(Some(name), verb)
        .ok_or_else(|| format!("Unknown {name} command: {verb}. See ply {name} --help"))?;
    if wants_help(cmd, rest)? {
        return Ok(usage(cmd));
    }
    match (name, verb) {
        ("job", "run" | "pty") => jobs::start(verb == "pty", rest),
        ("job", _) => jobs::cli(tail),
        ("mcp", _) => {
            args.remove(0);
            hub::cli(args, |wire| rpc(&json!({"op":"mcp","args":wire})))
        }
        ("context", "compact") => execute("compact", rest),
        ("context", _) => runtime::context(tail),
        ("reply", "read") => execute("reply-read", rest),
        ("file", "fill") => file_requests::fill_from_terminal(rest),
        ("file", "request" | "requests" | "cancel") => execute(&format!("file-{verb}"), rest),
        ("schedule", "add") => execute("schedule", rest),
        ("schedule", "list") => execute("automations", rest),
        ("schedule", "resume") => execute("enable", rest),
        ("schedule", "remove") => execute("unschedule", rest),
        ("ui", "tabs") => panes::tabs(rest),
        ("ui", "run" | "open") if rest.is_empty() => {
            Err(format!("Expected {} {}", cmd.name, cmd.usage).into())
        }
        ("ui", "run") => execute("ui", rest),
        ("ui", "open") => execute("pane", rest),
        ("ui", "close") if rest.is_empty() => execute("ui", tail),
        ("ui", "close" | "focus") => {
            if rest.len() != 1 {
                return Err(format!("Expected {} {}", cmd.name, cmd.usage).into());
            }
            args.swap(1, 2);
            args[0] = "--agent".into();
            execute("ui", &args)
        }
        ("ui", "split") => {
            args[2] = match rest.first().map(String::as_str) {
                Some("right") => "--right".into(),
                Some("down") => "--down".into(),
                _ => return Err("Expected ply ui split right|down [ID...] [--from ID]".into()),
            };
            execute("pane", &args[2..])
        }
        ("agent", "spawn")
            if rest.iter().any(|s| s == "--detach") && agents::Args::parse(rest)?.has("detach") =>
        {
            Err("Use ply agent spawn --root to create an independent root".into())
        }
        _ => execute(verb, rest),
    }
}

fn execute(op: &str, rest: &[String]) -> Result<Value> {
    match op {
        "where" if rest.is_empty() => Ok(json!({
            "os": env::consts::OS, "arch": env::consts::ARCH, "cwd": workdir::current(),
        })),
        "where" => Err("usage: ply where".into()),
        "init" => {
            init()?;
            Ok(json!({"home":home(),"bin":home().join("bin")}))
        }
        "serve" | "bridge" if !rest.is_empty() && rest != ["--local"] => {
            Err(format!("usage: ply {op} [--local]").into())
        }
        "serve" => {
            if rest == ["--local"] {
                local::init_daemon()?;
            }
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(home())?;
            // A losing daemon must not redirect children's bin/ply symlink.
            let _instance =
                daemon::try_lock("instance.lock")?.ok_or("another Ply daemon owns this home")?;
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
            let mut first = String::new();
            if rest.is_empty() {
                io::stdin().lock().read_line(&mut first)?;
                if let Ok(q) = serde_json::from_str::<Value>(&first) {
                    if q["op"] == "tunnel" {
                        let port = q["port"]
                            .as_u64()
                            .and_then(|n| n.try_into().ok())
                            .unwrap_or(0);
                        tunnel::run(port)?;
                        return Ok(Value::Null);
                    }
                    if q["op"] == "media" && q["stream"] == true {
                        return media::stream(&q);
                    }
                }
            }
            let (socket, mut retry) = if rest == ["--local"] {
                match local::connect() {
                    Ok(connection) => connection,
                    Err(e) => {
                        // The desktop reads the first reply, not the bridge's stderr.
                        if io::stdin().lock().lines().next().is_some() {
                            println!("{}", json!({"error":format!("Local Ply: {e}")}));
                        }
                        return Err(e);
                    }
                }
            } else {
                (connect_bridge()?, None)
            };
            let mut reader = BufReader::new(socket);
            let mut out = io::stdout().lock();
            let mut reply = Vec::new();
            let first = (!first.is_empty()).then(|| Ok(first.trim_end().to_owned()));
            for line in first.into_iter().chain(io::stdin().lock().lines()) {
                let mut request = line?;
                request.push('\n');
                if retry.is_some_and(|t| std::time::Instant::now() >= t) {
                    let (next, later) = local::connect()?;
                    if later.is_none() {
                        reader = BufReader::new(next);
                    }
                    retry = later;
                }
                reader.get_mut().write_all(request.as_bytes())?;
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
        "quota" if rest.first().is_some_and(|s| s == "reset") => quota::reset(&rest[1..]),
        "states" => states::run(rest),
        "shell" => runtime::shell(rest),
        #[cfg(target_os = "macos")]
        "setup-omp" => provider::omp::setup(rest),
        "login" => {
            let [name] = rest else {
                return Err("usage: ply login claude|codex|agy".into());
            };
            match name.as_str() {
                "agy" => provider::login_agy()?,
                "claude" | "codex" => provider::omp::login(name)?,
                _ => return Err("usage: ply login claude|codex|agy".into()),
            }
            db()?.execute("DELETE FROM settings WHERE key='catalog'", [])?;
            rpc(&json!({"op":"refresh-usage"}))
        }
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
            let mut q = json!({"op":op,"args":rest,"caller":env::var("PLY_AGENT").ok(),"cwd":workdir::current()});
            if op == "wait" {
                if env::var_os("PLY_JOB").is_some() {
                    q["caller"] = Value::Null;
                } else if let Ok(seq) = env::var("PLY_SHELL_SEQ") {
                    q["shell"] = seq.parse::<i64>()?.into();
                }
            }
            if matches!(
                op,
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
            if op == "view" {
                let mut visible = 0;
                let mut nearby = 0;
                for line in answer.as_str().unwrap_or_default().lines() {
                    if line.starts_with("visible\t") {
                        visible += 1;
                    } else {
                        nearby += 1;
                    }
                }
                eprintln!(
                    "Viewport only: {visible} visible rows, {nearby} nearby. Check published replies with ply reply read SEQ..."
                );
            }
            if matches!(
                op,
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
    #[cfg(target_os = "linux")]
    process_group::exec(env::args_os());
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
