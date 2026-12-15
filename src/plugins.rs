//! A plugin is a trusted host executable. Only its view and pane-local state cross the bridge.
use crate::{Result, home};
use plywake_plugin::{Request, VERSION, Value, View, json, validate_input};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

const MAX_OUTPUT: usize = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(5);

pub(crate) fn resolve(name: &str) -> Result<PathBuf> {
    if name.is_empty()
        || name.len() > 64
        || !name.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || (i > 0 && matches!(b, b'-' | b'_'))
        })
    {
        return Err("expected a plugin name, not a path or command".into());
    }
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

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Process(Option<Child>);
impl Drop for Process {
    fn drop(&mut self) {
        // On timeout even an exited leader can have a shell holding the output pipe.
        // The group is ours until we reap the leader.
        if let Some(child) = self.0.as_mut() {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
        }
    }
}

fn invoke(path: &Path, input: Request) -> Result<Vec<u8>> {
    ACTIVE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < 8).then_some(n + 1)
        })
        .map_err(|_| "plugin workers are busy")?;
    let _slot = Slot;
    let deadline = Instant::now() + DEADLINE;
    let (mut host, guest) = UnixStream::pair()?;
    let mut process = Process(Some(
        Command::new(path)
            .current_dir(home())
            .env_remove("PLYWAKE_AGENT")
            .process_group(0)
            .stdin(OwnedFd::from(guest.try_clone()?))
            .stdout(OwnedFd::from(guest))
            .stderr(Stdio::null())
            .spawn()?,
    ));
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
        if let Some(status) = process.0.as_mut().unwrap().try_wait()? {
            process.0 = None;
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
    let path = resolve(q["plugin"].as_str().ok_or("missing plugin name")?)?;
    let input = Request {
        version: VERSION,
        state: q["state"].take(),
        action: serde_json::from_value(q["action"].take())?,
    };
    validate_input(&input.state, input.action.as_deref())?;
    let bytes = invoke(&path, input)?;
    let revision = format!("{:x}", Sha256::digest(&bytes));
    let view: Value = serde_json::from_slice(&bytes)?;
    if let Some(error) = view["error"].as_str() {
        return Err(error.chars().take(512).collect::<String>().into());
    }
    if q["revision"] == revision {
        return Ok(Value::Null);
    }
    let view: View = serde_json::from_value(view)?;
    view.validate()?;
    Ok(json!({"revision":revision,"view":view}))
}
