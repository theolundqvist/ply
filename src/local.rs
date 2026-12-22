//! Desktop-managed local daemon. Only `bridge --local` may bootstrap it; an
//! ordinary CLI, SSH bridge or daemon must never take over this lifecycle.
use crate::*;
use std::{
    fs::File,
    io::Read,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    process::{Child, Command, Stdio},
    sync::OnceLock,
    thread,
    time::Instant,
};

static BUILD: OnceLock<(PathBuf, String)> = OnceLock::new();

pub(crate) fn managed() -> bool {
    BUILD.get().is_some()
}

fn prepare() -> Result<(PathBuf, String)> {
    let root = home();
    if !root.is_absolute() || root != PathBuf::from(user_home()?).join(".ply-local") {
        return Err("Local Ply requires PLY_HOME=$HOME/.ply-local".into());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    let meta = root.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(format!("Expected a private directory (0700) at {}", root.display()).into());
    }
    for name in ["bin", "sessions.db"] {
        if root.join(name).is_symlink() {
            return Err(
                format!("Local Ply will not follow a symlink at ~/.ply-local/{name}").into(),
            );
        }
    }
    if let Ok(meta) = root.join("server.sock").symlink_metadata()
        && !meta.file_type().is_socket()
    {
        return Err("Refusing to replace a non-socket at ~/.ply-local/server.sock".into());
    }
    // Capture at startup, before a future bundle swap can change this path.
    let exe = env::current_exe()?;
    let build = fingerprint(&exe)?;
    Ok((exe, build))
}

// Package versions (and sometimes git revisions) are shared across builds.
fn fingerprint(exe: &std::path::Path) -> io::Result<String> {
    let meta = exe.metadata()?;
    Ok(format!(
        "{}:{}:{}:{}:{}",
        exe.display(),
        meta.dev(),
        meta.ino(),
        meta.mtime(),
        meta.mtime_nsec()
    ))
}

pub(crate) fn init_daemon() -> Result<()> {
    BUILD.set(prepare()?).expect("initialized twice");
    Ok(())
}

pub(crate) fn status(q: &Value) -> Result<Value> {
    let (path, build) = BUILD.get().ok_or("Not a desktop-managed local daemon")?;
    let mut retiring = false;
    if let Some(wanted) = q["build"].as_str()
        && wanted != build
    {
        // A stale bridge or an unrelated copy must not replace a healthy daemon.
        if fingerprint(path)? != wanted {
            return Err("Local Ply installation changed".into());
        }
        retiring = daemon::retire_if_idle();
    }
    Ok(
        json!({"build":build,"revision":option_env!("PLY_REVISION"),"pid":std::process::id(),"retiring":retiring}),
    )
}

fn start(exe: &std::path::Path) -> Result<Child> {
    let log = File::options()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(home().join("daemon.log"))?;
    let mut child = Command::new(exe);
    child
        .args(["serve", "--local"])
        .current_dir(user_home()?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    // A bridge is short-lived and the desktop kills it on disconnect. Agent
    // turns, jobs and schedules must not share its process group or pipes.
    unsafe {
        child.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(child.spawn()?)
}

fn probe(socket: &mut UnixStream, build: &str) -> Result<Option<bool>> {
    let timeout = Some(Duration::from_secs(3));
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    let mut reply = String::new();
    let handshake = writeln!(socket, "{}", json!({"op":"local-daemon","build":build}))
        .and_then(|_| BufReader::new(socket.take(8192)).read_line(&mut reply));
    // An idle daemon can exit before the retirement acknowledgement arrives.
    match handshake {
        Ok(0) => return Ok(None),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            return Ok(None);
        }
        result => {
            result?;
        }
    }
    let response: Value = serde_json::from_str(&reply)?;
    let running = response["ok"]["build"]
        .as_str()
        .ok_or("Another daemon owns the local Ply home")?;
    if response["ok"]["retiring"] == true {
        return Ok(None);
    }
    socket.set_read_timeout(None)?;
    socket.set_write_timeout(None)?;
    Ok(Some(running == build))
}

// Concurrent windows, uploads and searches all open their own bridges. Make
// the check, optional retirement and startup a single operation per home.
pub(crate) fn connect() -> Result<(UnixStream, Option<Instant>)> {
    let (exe, build) = prepare()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let wait = || -> Result<()> {
        if Instant::now() >= deadline {
            return Err("Timed out waiting for the local Ply daemon".into());
        }
        thread::sleep(Duration::from_millis(50));
        Ok(())
    };
    let _guard = loop {
        if let Some(lock) = daemon::try_lock("bootstrap.lock")? {
            break lock;
        }
        wait()?;
    };
    let mut child: Option<Child> = None;
    loop {
        if let Some(process) = child.as_mut()
            && let Some(status) = process.try_wait()?
        {
            return Err(
                format!("Local Ply daemon exited ({status}); see ~/.ply-local/daemon.log").into(),
            );
        }
        match UnixStream::connect(home().join("server.sock")) {
            Ok(mut socket) => {
                if let Some(current) = probe(&mut socket, &build)? {
                    // A long-lived bridge should retry an upgrade after active
                    // turns finish; never interrupt them or replay UI requests.
                    let retry = (!current).then(|| Instant::now() + Duration::from_secs(2));
                    if let Some(mut process) = child {
                        thread::spawn(move || {
                            let _ = process.wait();
                        });
                    }
                    return Ok((socket, retry));
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                // The socket disappears before all shutdown work is complete.
                if child.is_none() && daemon::try_lock("instance.lock")?.is_some() {
                    child = Some(start(&exe)?);
                }
            }
            Err(e) => return Err(e.into()),
        }
        wait()?;
    }
}
