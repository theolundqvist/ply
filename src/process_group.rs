//! A child can leave a Bash/PTY process group with setsid(). On hosts with
//! delegated cgroup v2, keep those descendants in the agent's scope too.
//! Otherwise the normal shell and job supervisor group cleanup still applies.
//!
//! Next to the daemon's own group (`ply-daemon`) there is a limited group for
//! each agent, `ply-agent-ID`, with an inner group for each shell command
//! (`sh-SEQ-INDEX`) and job (`job-ID`), so either can be stopped as a whole.
//! A job without an agent gets a limited `ply-job-ID`. Supervisors stay out of
//! all of these, in `ply-supervisors`.
use crate::{Connection, Result};
use rusqlite::OptionalExtension;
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
const AGENT: &str = "ply-agent-";
const JOB: &str = "ply-job-";
const SUPERVISORS: &str = "ply-supervisors";

fn current() -> Option<PathBuf> {
    let groups = fs::read_to_string("/proc/self/cgroup").ok()?;
    let relative = groups.lines().find_map(|s| s.strip_prefix("0::/"))?;
    Some(PathBuf::from("/sys/fs/cgroup").join(relative))
}

fn name(dir: &Path) -> &str {
    dir.file_name().and_then(OsStr::to_str).unwrap_or_default()
}

/// The kernel picks a victim by size and this score. Never the daemon.
pub fn expendable() {
    let _ = fs::write("/proc/self/oom_score_adj", "500");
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
    // And when their groups together reach a limit on the whole unit.
    fs::write(daemon.join("memory.min"), "2G")?;
    for dir in children(base) {
        if name(&dir).starts_with(AGENT) || name(&dir).starts_with(JOB) {
            limit(&dir);
        }
    }
    Ok(())
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

fn base() -> Option<&'static Path> {
    static BASE: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        let dir = current()?;
        // A CLI launched by an agent or a job already lives in one of the groups.
        let group = dir.ancestors().find(|d| {
            [DAEMON, SUPERVISORS].contains(&name(d))
                || name(d).starts_with(AGENT)
                || name(d).starts_with(JOB)
        });
        Some(group.and_then(Path::parent).unwrap_or(&dir).into())
    });
    BASE.as_deref()
}

fn path(agent: &str) -> Option<PathBuf> {
    if !matches!(agent.len(), 8 | 32) || !agent.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(base()?.join(format!("{AGENT}{agent}")))
}

/// The group of one shell command or job.
pub struct Group(PathBuf);

impl Group {
    pub fn agent(agent: &str) -> Option<Self> {
        Self::create(path(agent)?, None)
    }

    pub fn shell(agent: &str, seq: i64, index: usize) -> Option<Self> {
        Self::create(path(agent)?, Some(&format!("sh-{seq}-{index}")))
    }

    pub fn job(agent: Option<&str>, id: &str) -> Option<Self> {
        match agent {
            Some(agent) => Self::create(path(agent)?, Some(&format!("job-{id}"))),
            None => Self::create(base()?.join(format!("{JOB}{id}")), None),
        }
    }

    fn create(outer: PathBuf, inner: Option<&str>) -> Option<Self> {
        // `sweep` may remove an empty outer group in between.
        for _ in 0..2 {
            if fs::create_dir(&outer).is_ok() {
                limit(&outer);
            }
            let dir = inner.map_or(outer.clone(), |inner| outer.join(inner));
            if inner.is_some() {
                let _ = fs::create_dir(&dir);
            }
            if dir.is_dir() {
                return Some(Self(dir));
            }
        }
        None
    }

    fn procs(&self) -> PathBuf {
        self.0.join("cgroup.procs")
    }

    pub fn kill(&self) {
        let _ = fs::write(self.0.join("cgroup.kill"), "1");
        self.close();
    }

    /// Fails while a daemonized process remains. `sweep` retries.
    pub fn close(&self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// Runs `program` in `group`, killed when the calling thread dies. `pre_exec` would make
/// std fork, copying the daemon's page tables while every other thread waits on its memory lock,
/// so `exec` does the setup after a posix_spawn instead.
#[cfg(target_os = "linux")]
pub fn command(group: Option<&Group>, program: impl AsRef<OsStr>) -> Command {
    // Unlike current_exe, this link still runs after an update replaced the binary.
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg(EXEC)
        .arg(std::process::id().to_string())
        .arg(group.map(Group::procs).unwrap_or_default())
        .arg(program);
    cmd
}

#[cfg(not(target_os = "linux"))]
pub fn command(_group: Option<&Group>, program: impl AsRef<OsStr>) -> Command {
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
        expendable();
        Err(Command::new(program).args(args.by_ref()).exec())
    };
    if let Err(e) = run() {
        eprintln!("ply: could not start command: {e}");
    }
    std::process::exit(127)
}

/// Supervisors outlive the shell or job that launched them and must survive
/// tearing down their own.
pub fn supervise(cmd: &mut Command) {
    if let Some(dir) = base().map(|dir| dir.join(SUPERVISORS)) {
        let _ = fs::create_dir(&dir);
        attach(cmd, &Group(dir));
    }
}

pub fn attach(cmd: &mut Command, group: &Group) {
    let Ok(procs) = fs::OpenOptions::new().write(true).open(group.procs()) else {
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
    for group in children(&dir) {
        let _ = fs::remove_dir(group);
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

/// Stop what finished work left behind: everything of a killed agent, jobs that
/// lost their supervisor, and processes daemonized from the shells of a subagent
/// that has been idle since `idle`. A root agent keeps those: its user may still
/// be using them. Also removes empty groups.
pub fn sweep(c: &Connection, idle: i64) -> Result<()> {
    // Not a nested daemon, which shares these groups with its parent.
    let Some(base) = base().filter(|_| current().is_some_and(|d| d.ends_with(DAEMON))) else {
        return Ok(());
    };
    let empty = |dir: &Path| {
        fs::read_to_string(dir.join("cgroup.events")).is_ok_and(|s| s.contains("populated 0"))
    };
    // A new group is empty until its command starts.
    let settled = |dir: &Path| {
        let created = fs::metadata(dir).and_then(|m| m.modified()).ok();
        created.is_some_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(60)))
    };
    let ended = |job: &str| {
        c.prepare_cached("SELECT 1 FROM jobs WHERE id=? AND ended IS NOT NULL")?
            .exists([job])
    };
    for dir in children(base).into_iter().filter(|dir| settled(dir)) {
        if let Some(job) = name(&dir).strip_prefix(JOB) {
            if empty(&dir) || ended(job)? {
                Group(dir).kill();
            }
            continue;
        }
        let Some(agent) = name(&dir).strip_prefix(AGENT) else {
            continue;
        };
        let (killed, idle) = c
            .prepare_cached(
                "SELECT state='killed',parent IS NOT NULL AND updated<=?2
                   AND state IN ('idle','interrupted','error') FROM agents WHERE id=?1",
            )?
            .query_row((agent, idle), |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .unwrap_or((false, false));
        if killed {
            kill(agent)?;
            continue;
        }
        for dir in children(&dir).into_iter().filter(|dir| settled(dir)) {
            let done = match name(&dir).strip_prefix("job-") {
                Some(job) => ended(job)?,
                None => idle,
            };
            if done || empty(&dir) {
                Group(dir).kill();
            }
        }
        Group(dir).close();
    }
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
