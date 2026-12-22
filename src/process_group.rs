//! A child can leave a Bash/PTY process group with setsid(). On hosts with
//! delegated cgroup v2, keep those descendants in the agent's scope too.
//! Otherwise the normal shell and job supervisor group cleanup still applies.
use std::{
    fs,
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

fn path(agent: &str) -> Option<PathBuf> {
    static BASE: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        let groups = fs::read_to_string("/proc/self/cgroup").ok()?;
        let relative = groups.lines().find_map(|s| s.strip_prefix("0::/"))?;
        let mut dir = PathBuf::from("/sys/fs/cgroup").join(relative);
        // A job supervisor launched from Bash already lives in a scope.
        if dir.file_name()?.to_str()?.starts_with("ply-agent-") {
            dir.pop();
        }
        Some(dir)
    });
    if !matches!(agent.len(), 8 | 32) || !agent.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(BASE.as_ref()?.join(format!("ply-agent-{agent}")))
}

pub fn attach(cmd: &mut Command, agent: &str) {
    let Some(dir) = path(agent) else { return };
    let _ = fs::create_dir(&dir);
    let Ok(procs) = fs::OpenOptions::new()
        .write(true)
        .open(dir.join("cgroup.procs"))
    else {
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
