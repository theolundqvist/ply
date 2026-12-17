//! A plugin is a trusted host executable. Only its view and pane-local state cross the bridge.
use crate::{Connection, Result, agents, home};
use ply_plugin::{Request, VERSION, Value, View, json, validate_input};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{
            fs::{DirBuilderExt, MetadataExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

mod scape;

const MAX_OUTPUT: usize = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(5);

fn resolve(name: &str) -> Result<PathBuf> {
    ply_plugin::validate_name(name)?;
    let dir = home().join("plugins");
    let path = dir.join(name);
    let uid = unsafe { libc::geteuid() };
    for (file, directory) in [(&dir, true), (&path, false)] {
        let meta =
            fs::symlink_metadata(file).map_err(|e| format!("plugin {name} not installed: {e}"))?;
        let valid_type = if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if !valid_type || meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
            return Err(format!(
                "expected a private, owner-installed plugin (mode 0700): {}",
                file.display()
            )
            .into());
        }
    }
    Ok(path)
}

pub(crate) fn catalog(known: &Value) -> Result<Value> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let managed = PathBuf::from(std::env::var_os("HOME").ok_or("Missing HOME")?)
        .join(".cache/ply/daemon/source");
    let source = if managed.join(".ply-snapshot").is_file() {
        managed
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    };
    let mut plugins = Vec::new();
    for dir in fs::read_dir(source.join("plugins"))? {
        let dir = dir?;
        let Ok(name) = dir.file_name().into_string() else {
            continue;
        };
        if !dir.file_type()?.is_dir() || ply_plugin::validate_name(&name).is_err() {
            continue;
        }
        let path = dir.path();
        let image = path.join("preview.png");
        if !image.is_file() || image.is_symlink() || image.metadata()?.len() > MAX_OUTPUT as u64 {
            continue;
        }
        let manifest = path.join("Cargo.toml");
        let metadata: Value = if manifest.is_file()
            && !manifest.is_symlink()
            && manifest.metadata()?.len() <= MAX_OUTPUT as u64
        {
            toml::from_str(&fs::read_to_string(manifest)?).unwrap_or_default()
        } else if path.join("main.rs").is_file() {
            Value::Null
        } else {
            continue;
        };
        let package = &metadata["package"];
        let authors = package["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| s.split('<').next().unwrap_or_default().trim())
            .filter(|s| !s.is_empty() && !s.contains('@'))
            .collect::<Vec<_>>()
            .join(", ");
        let title = name
            .split(['-', '_'])
            .map(|word| {
                if word.len() <= 2 {
                    word.to_ascii_uppercase()
                } else {
                    format!("{}{}", word[..1].to_ascii_uppercase(), &word[1..])
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let prompt = format!(
            "Install plugin {name}, customize the code as much as needed and open it in a pane beside this one with `ply plugin {name} --right`.\n\nWork from a private copy of `{}`. See `../README.md` for installation.",
            path.display()
        );
        let image = fs::read(image)?;
        let mut item = json!({
            "name":name, "title":title, "prompt":prompt, "authors":authors,
            "version":package["version"].as_str(), "description":package["description"].as_str(),
            "installed":resolve(&name).is_ok()
        });
        if !known[&name]
            .as_str()
            .is_some_and(|digest| digest == format!("{:x}", Sha256::digest(&image)))
        {
            item["preview"] = STANDARD.encode(image).into();
        }
        plugins.push(item);
    }
    plugins.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(Value::Array(plugins))
}

pub(crate) fn installed() -> Vec<String> {
    let Ok(files) = fs::read_dir(home().join("plugins")) else {
        return Vec::new();
    };
    let mut names: Vec<_> = files
        .flatten()
        .filter_map(|file| file.file_name().into_string().ok())
        .filter(|name| resolve(name).is_ok())
        .collect();
    names.sort_unstable();
    names
}

// Opening a view never submits agent work. Check installation outside the
// sessions writer lock; recheck the receipt inside it for concurrent retries.
pub(crate) fn place(db: &mut Connection, req: &Value, raw: &[String]) -> Result<Value> {
    let args = agents::Args::parse(raw)?;
    if args.words.len() != 1
        || args.flags.keys().any(|k| {
            !matches!(
                k.as_str(),
                "key" | "from" | "left" | "right" | "up" | "down"
            )
        })
    {
        return Err("expected ply plugin NAME [--right|--down] [--from ID]".into());
    }
    let mut directions = ["left", "right", "up", "down"]
        .into_iter()
        .filter(|d| args.has(d));
    let direction = directions.next().unwrap_or("right");
    if directions.next().is_some() {
        return Err("choose one split direction".into());
    }
    let caller = req["caller"].as_str();
    let cwd = req["cwd"].as_str().unwrap_or(".");
    let key = args
        .get("key")
        .or(req["key"].as_str())
        .ok_or("mutation requires a stable key")?;
    let signature = json!(["plugin", caller, raw, cwd, req["attachments"]]).to_string();
    if let Some(reply) = agents::receipt(db, key, &signature)? {
        return Ok(reply);
    }
    let name = args.first()?;
    resolve(name)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(reply) = agents::receipt(&tx, key, &signature)? {
        return Ok(reply);
    }
    if let Some(owner) = caller {
        agents::alive(&tx, owner)?;
    }
    let target = match args.get("from") {
        None => caller.map(str::to_owned),
        Some("self") => Some(caller.ok_or("self requires a calling agent")?.to_owned()),
        Some(id) => Some(agents::resolve(&tx, id)?),
    };
    let data = json!({"caller":target,"cwd":cwd,"plugin":name,"direction":direction});
    let queued = agents::enqueue_placement(&tx, data)?;
    let reply = json!({"queued":queued,"plugin":name,"direction":direction});
    tx.execute(
        "INSERT INTO receipts VALUES(?,?,?)",
        (key, signature, reply.to_string()),
    )?;
    tx.commit()?;
    Ok(reply)
}

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Process(Option<Child>);
impl Process {
    // Observe without reaping: until wait(), the group ID cannot be reused.
    // Even a successful render can leave helpers running with stdout closed.
    fn exited(&self) -> io::Result<bool> {
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                self.0.as_ref().unwrap().id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == -1
            {
                return Err(io::Error::last_os_error());
            }
            Ok(info.si_pid() != 0)
        }
    }

    fn finish(&mut self) -> io::Result<std::process::ExitStatus> {
        let mut child = self.0.take().unwrap();
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        child.wait()
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if self.0.is_some() {
            let _ = self.finish();
        }
    }
}

// Runs between fork and exec. Only async-signal-safe calls, and never raise
// either inherited limit. The daemon and normal agent jobs are unaffected.
fn limit_child() -> io::Result<()> {
    for (resource, cap) in [
        (libc::RLIMIT_AS, 256 * 1024 * 1024),
        (libc::RLIMIT_CPU, 3),
        (libc::RLIMIT_NOFILE, 128),
        (libc::RLIMIT_CORE, 0),
    ] {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        unsafe {
            if libc::getrlimit(resource, &mut limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            limit.rlim_max = limit.rlim_max.min(cap);
            limit.rlim_cur = limit.rlim_cur.min(limit.rlim_max);
            if libc::setrlimit(resource, &limit) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

fn invoke(path: &Path, input: Request) -> Result<Vec<u8>> {
    let deadline = Instant::now() + DEADLINE;
    // A relative file write belongs to this plugin, never beside sessions.db.
    let root = home().join("plugin-data");
    let cwd = root.join(path.file_name().unwrap());
    for dir in [&root, &cwd] {
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let meta = fs::symlink_metadata(dir)?;
        if !meta.is_dir()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o7777 != 0o700
        {
            return Err("expected a private plugin data directory".into());
        }
    }
    let (mut host, guest) = UnixStream::pair()?;
    let mut cmd = Command::new(path);
    unsafe {
        cmd.pre_exec(limit_child);
    }
    let mut process = Process(Some(
        cmd.current_dir(&cwd)
            .env("PWD", &cwd)
            .env_remove("PLY_AGENT")
            .env_remove("PLY_JOB")
            .env_remove("PLY_DISPLAY_FILE")
            .process_group(0)
            .stdin(OwnedFd::from(guest.try_clone()?))
            .stdout(OwnedFd::from(guest))
            .stderr(Stdio::null())
            .spawn()?,
    ));
    drop(cmd); // Release the parent copies of the guest socket so EOF can arrive.
    host.set_write_timeout(Some(DEADLINE))?;
    host.write_all(&serde_json::to_vec(&input)?)?;
    host.shutdown(Shutdown::Write)?;
    let mut out = Vec::new();
    let mut buf = [0; 16 * 1024];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("plugin timed out after 5s".into());
        }
        host.set_read_timeout(Some(remaining))?;
        let n = host.read(&mut buf).map_err(|err| match err.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                "plugin timed out after 5s".into()
            }
            _ => err.to_string(),
        })?;
        if n == 0 {
            break;
        }
        if out.len() + n > MAX_OUTPUT {
            return Err("plugin output exceeds 1 MiB".into());
        }
        out.extend_from_slice(&buf[..n]);
    }
    loop {
        if process.exited()? {
            let status = process.finish()?;
            if !status.success() {
                return Err(format!("plugin exited with {status}").into());
            }
            return Ok(out);
        }
        if Instant::now() >= deadline {
            return Err("plugin timed out after 5s".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) fn render(mut q: Value) -> Result<Value> {
    // Include decoding and validation in the concurrency budget too.
    ACTIVE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < 8).then_some(n + 1)
        })
        .map_err(|_| "plugin workers are busy")?;
    let _slot = Slot;
    let name = q["plugin"]
        .as_str()
        .ok_or("missing plugin name")?
        .to_owned();
    let input = Request {
        version: VERSION,
        viewport: serde_json::from_value::<Option<ply_plugin::Viewport>>(q["viewport"].take())?
            .unwrap_or_default(),
        state: q["state"].take(),
        action: serde_json::from_value(q["action"].take())?,
    };
    validate_input(&input.state, input.action.as_deref())?;
    let bytes = if name == "scape-draft" {
        if q["revision"].is_string() && input.action.is_none() {
            return Ok(Value::Null);
        }
        serde_json::to_vec(&scape::draft(input)?)?
    } else {
        invoke(&resolve(&name)?, input)?
    };
    let revision = format!("{:x}", Sha256::digest(&bytes));
    let view: Value = serde_json::from_slice(&bytes)?;
    if let Some(error) = view["error"].as_str() {
        return Err(error.chars().take(512).collect::<String>().into());
    }
    if q["revision"] == revision {
        return Ok(Value::Null);
    }
    let view = View::decode(view)?;
    Ok(json!({"revision":revision,"view":view}))
}
