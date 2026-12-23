//! A child can leave a Bash/PTY process group with setsid(). On hosts with
//! delegated cgroup v2, keep those descendants in the agent's scope too.
//! Otherwise the normal shell and job supervisor group cleanup still applies.
use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

// The unit's DelegateSubgroup. A group that limits its children can't hold processes itself.
const DAEMON: &str = "ply-daemon";
#[cfg(target_os = "linux")]
const EXEC: &str = "__exec";

fn current() -> Option<PathBuf> {
    let groups = fs::read_to_string("/proc/self/cgroup").ok()?;
    let relative = groups.lines().find_map(|s| s.strip_prefix("0::/"))?;
    Some(PathBuf::from("/sys/fs/cgroup").join(relative))
}

// Each agent's commands share one limit, so a runaway build can't starve the host.
fn limit(dir: &Path) {
    for (name, file) in [
        ("PLY_AGENT_CPU_MAX", "cpu.max"),
        ("PLY_AGENT_MEMORY_MAX", "memory.max"),
        ("PLY_AGENT_SWAP_MAX", "memory.swap.max"),
    ] {
        if let Ok(value) = env::var(name)
            && let Err(e) = fs::write(dir.join(file), &value)
        {
            eprintln!("Could not set {file} to {value} for {}: {e}", dir.display());
        }
    }
}

// Call before any agent command starts. Does nothing without DelegateSubgroup.
pub fn init() -> io::Result<()> {
    let Some(daemon) = current().filter(|dir| dir.ends_with(DAEMON)) else {
        return Ok(());
    };
    let base = daemon.parent().unwrap();
    // Commands left by a daemon that ran without the subgroup.
    for pid in fs::read_to_string(base.join("cgroup.procs"))?.lines() {
        let _ = fs::write(daemon.join("cgroup.procs"), pid);
    }
    fs::write(base.join("cgroup.subtree_control"), "+cpu +memory")?;
    // Chats must stay responsive while agents saturate the host.
    fs::write(daemon.join("cpu.weight"), "10000")?;
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("ply-agent-")
        {
            limit(&entry.path());
        }
    }
    Ok(())
}

fn path(agent: &str) -> Option<PathBuf> {
    static BASE: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        let mut dir = current()?;
        // A job supervisor launched from Bash already lives in a scope.
        if dir.ends_with(DAEMON) || dir.file_name()?.to_str()?.starts_with("ply-agent-") {
            dir.pop();
        }
        Some(dir)
    });
    if !matches!(agent.len(), 8 | 32) || !agent.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(BASE.as_ref()?.join(format!("ply-agent-{agent}")))
}

fn create(agent: &str) -> Option<PathBuf> {
    let dir = path(agent)?;
    if fs::create_dir(&dir).is_ok() {
        limit(&dir);
    }
    Some(dir.join("cgroup.procs"))
}

/// Runs `program` in the agent's group, killed when the calling thread dies. `pre_exec` would make
/// std fork, copying the daemon's page tables while every other thread waits on its memory lock,
/// so `exec` does the setup after a posix_spawn instead.
#[cfg(target_os = "linux")]
pub fn command(agent: &str, program: impl AsRef<OsStr>) -> Command {
    // Unlike current_exe, this link still runs after an update replaced the binary.
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg(EXEC)
        .arg(std::process::id().to_string())
        .arg(create(agent).unwrap_or_default())
        .arg(program);
    cmd
}

#[cfg(not(target_os = "linux"))]
pub fn command(_agent: &str, program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

/// Child side of `command`; returns only when `args` is not such a launch.
#[cfg(target_os = "linux")]
pub fn exec(mut args: env::ArgsOs) {
    if args.nth(1).is_none_or(|arg| arg != EXEC) {
        return;
    }
    let mut run = || -> io::Result<()> {
        let mut next = || args.next().ok_or(io::ErrorKind::InvalidInput);
        let parent = next()?;
        let procs = next()?;
        let program = next()?;
        if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if parent != *unsafe { libc::getppid() }.to_string() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // Some hosts refuse migration; the inherited group and normal supervision still apply.
        let _ = fs::write(procs, "0");
        Err(Command::new(program).args(args.by_ref()).exec())
    };
    if let Err(e) = run() {
        eprintln!("ply: could not start command: {e}");
    }
    std::process::exit(127)
}

pub fn attach(cmd: &mut Command, agent: &str) {
    let Some(procs) = create(agent) else { return };
    let Ok(procs) = fs::OpenOptions::new().write(true).open(procs) else {
        return;
    };
    // Move only the child, before it can fork. No allocation after fork.
    unsafe {
        cmd.pre_exec(move || {
            // Some hosts allow opening the file but not migration. In that
            // case keep the inherited group and rely on normal supervision.
            libc::write(procs.as_raw_fd(), b"0".as_ptr().cast(), 1);
            Ok(())
        });
    }
}

pub fn kill(agent: &str) -> io::Result<()> {
    let Some(dir) = path(agent) else {
        return Ok(());
    };
    match fs::write(dir.join("cgroup.kill"), "1") {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

// Like `timeout -k 2 SECONDS ...`, without requiring GNU coreutils on macOS.
pub fn output(cmd: &mut Command, timeout: Duration) -> io::Result<Output> {
    fn drain(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<io::Result<Vec<u8>>> {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
    }
    let mut child = cmd
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    let mut deadline = Instant::now() + timeout;
    let mut expired = false;
    loop {
        // Keep the leader unreaped while a descendant holds a pipe open: the
        // group ID remains ours to signal, even if the leader exited first.
        if stdout.is_finished()
            && stderr.is_finished()
            && let Some(status) = child.try_wait()?
        {
            if expired {
                break;
            }
            return Ok(Output {
                status,
                stdout: stdout.join().unwrap()?,
                stderr: stderr.join().unwrap()?,
            });
        }
        if Instant::now() >= deadline {
            let signal = if expired {
                libc::SIGKILL
            } else {
                libc::SIGTERM
            };
            unsafe { libc::killpg(child.id() as i32, signal) };
            if expired {
                child.wait()?;
                break;
            }
            expired = true;
            deadline = Instant::now() + Duration::from_secs(2);
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(io::ErrorKind::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_both_pipes_and_exit_status() {
        let cmd = &mut Command::new("sh");
        cmd.args([
            "-c",
            "printf out; dd if=/dev/zero bs=1024 count=256 >&2 2>/dev/null; printf err >&2; exit 7",
        ]);
        let result = output(cmd, Duration::from_secs(5)).unwrap();
        assert_eq!(result.status.code(), Some(7));
        assert_eq!(result.stdout, b"out");
        assert_eq!(result.stderr.len(), 256 * 1024 + 3);
        assert!(result.stderr.ends_with(b"err"));
    }

    #[test]
    fn graceful_exit_after_the_deadline_is_still_a_timeout() {
        let cmd = &mut Command::new("sh");
        cmd.args(["-c", "trap 'exit 0' TERM; sleep 30"]);
        let err = output(cmd, Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn bounds_inherited_pipes_after_the_leader_exits() {
        let cmd = &mut Command::new("sh");
        cmd.args(["-c", "sleep 30 & exit 0"]);
        let err = output(cmd, Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }
}
