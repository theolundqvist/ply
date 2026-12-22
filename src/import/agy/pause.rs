use super::*;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
fn owner(path: &Path) -> Result<i32> {
    use std::os::unix::fs::MetadataExt;
    let file = path.metadata()?;
    let device = format!(
        "{:02x}:{:02x}:{}",
        libc::major(file.dev()),
        libc::minor(file.dev()),
        file.ino()
    );
    let locks = fs::read_to_string("/proc/locks")?;
    for line in locks.lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        if let [_, "FLOCK", "ADVISORY", "WRITE", pid, target, ..] = fields.as_slice()
            && *target == device
        {
            return Ok(pid.parse()?);
        }
    }
    Err("No local Antigravity owner for this conversation".into())
}

// Never send Escape without proving both the lock owner and the foreground tty.
#[cfg(not(target_os = "linux"))]
fn foreground(_: &Path) -> Result<(i32, PathBuf)> {
    Err("Automatic pause requires Linux. Pause the conversation in Antigravity and rescan.".into())
}

#[cfg(target_os = "linux")]
fn foreground(lock: &Path) -> Result<(i32, PathBuf)> {
    let pid = owner(lock)?;
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let exe = fs::read_link(proc.join("exe"))?;
    let expected = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|p| p.join("agy"))
        .find(|p| p.is_file())
        .ok_or("agy not found")?;
    let stat = fs::read_to_string(proc.join("stat"))?;
    let fields = stat.rsplit_once(") ").ok_or("Missing process state")?.1;
    let tty = fs::read_link(proc.join("fd/0"))?;
    if exe != expected.canonicalize()?
        || !tty.starts_with("/dev/pts")
        || fields
            .split_whitespace()
            .nth(5)
            .and_then(|s| s.parse().ok())
            != Some(pid)
    {
        return Err("The selected Antigravity conversation is not a foreground terminal".into());
    }
    let mut held = Vec::new();
    for entry in fs::read_dir(proc.join("fd"))? {
        if let Ok(p) = fs::read_link(entry?.path())
            && p.parent().is_some_and(|p| p.ends_with("presence"))
        {
            held.push(p);
        }
    }
    if held != [lock.canonicalize()?] {
        return Err("Cannot confirm an exclusive Antigravity session".into());
    }
    Ok((pid, tty))
}

fn running(root: &Path, id: &str) -> Result<bool> {
    let account = one(root, id)?;
    Ok(account.items.get(id).ok_or("Missing conversation")?.running)
}

pub(in crate::import) fn pause(root: &Path, id: &str) -> Result<bool> {
    if !running(root, id)? {
        return Ok(false);
    }
    if id.contains('/') || id.is_empty() {
        return Err("Invalid Antigravity conversation ID".into());
    }
    let path = journal_path(root, id);
    let lock = path
        .parent()
        .and_then(Path::parent)
        .ok_or("Missing Antigravity directory")?
        .join("presence")
        .join(format!("{id}.lock"));
    let target = foreground(&lock)?;
    let panes = Command::new("tmux")
        .args([
            "list-panes",
            "-a",
            "-F",
            "#{pane_id} #{pane_tty} #{pane_in_mode}",
        ])
        .output()?;
    let list = std::str::from_utf8(&panes.stdout)?;
    let pane = list
        .lines()
        .find_map(|line| {
            let mut cols = line.split_whitespace();
            let pane = cols.next()?;
            (Path::new(cols.next()?) == target.1 && cols.next()? == "0").then_some(pane)
        })
        .ok_or("Cannot pause automatically: no matching Antigravity tmux pane")?;
    if !running(root, id)? {
        return Ok(false);
    }
    if foreground(&lock)? != target
        || !Command::new("tmux")
            .args(["send-keys", "-t", pane, "Escape"])
            .status()?
            .success()
    {
        return Err("Antigravity foreground changed; move cancelled".into());
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while running(root, id)? {
        if Instant::now() >= deadline {
            return Err("Antigravity did not confirm idle; no session moved".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(true)
}
