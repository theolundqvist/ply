//! A child can leave a Bash/PTY process group with setsid(). On hosts with
//! delegated cgroup v2, keep those descendants in the agent's scope too.
//! Otherwise the normal shell and job supervisor group cleanup still applies.
use std::{
    fs, io,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::PathBuf,
    process::Command,
    sync::LazyLock,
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
