//! Darwin job control. Keep the same poll loop, lock and socket protocol as Linux.
use super::{directory, socket_path};
use std::{
    fs::{self, File},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::symlink,
    },
    ptr,
};

pub(super) fn socket<T>(id: &str, f: impl FnOnce(&str) -> io::Result<T>) -> io::Result<T> {
    let path = socket_path(id);
    if let Some(path) = path.to_str().filter(|s| s.len() < 104) {
        return f(path);
    }
    // No /proc/self/fd on Darwin. Shorten only the lookup, never put the
    // control socket outside the private jobs directory or chdir the daemon.
    let link = format!("/tmp/.ply-{}", crate::id());
    symlink(std::path::absolute(directory())?, &link)?;
    let result = f(&format!("{link}/{id}.sock"));
    let _ = fs::remove_file(link);
    result
}

fn queue() -> io::Result<File> {
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn register(fd: &File, filter: i16, ident: i32, flags: u32) -> io::Result<()> {
    let event = libc::kevent {
        ident: ident as _,
        filter,
        flags: libc::EV_ADD | libc::EV_CLEAR,
        fflags: flags,
        data: 0,
        udata: ptr::null_mut(),
    };
    if unsafe { libc::kevent(fd.as_raw_fd(), &event, 1, ptr::null_mut(), 0, ptr::null()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn take(fd: &File) -> io::Result<libc::kevent> {
    let mut event = unsafe { std::mem::zeroed() };
    loop {
        if unsafe { libc::kevent(fd.as_raw_fd(), ptr::null(), 0, &mut event, 1, ptr::null()) } > 0 {
            return Ok(event);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

pub(super) struct Signals {
    pub fd: File,
    old: Vec<(i32, libc::sigaction)>,
}
impl Signals {
    pub fn new(signals: &[i32]) -> io::Result<Self> {
        let mut watch = Self {
            fd: queue()?,
            old: Vec::new(),
        };
        for &sig in signals {
            register(&watch.fd, libc::EVFILT_SIGNAL, sig, 0)?;
            // EVFILT_SIGNAL observes ignored signals. SIGCHLD must retain
            // SIG_DFL (set before spawn) so the kernel won't auto-reap.
            if sig != libc::SIGCHLD {
                unsafe {
                    let mut old = std::mem::zeroed();
                    let mut ignore: libc::sigaction = std::mem::zeroed();
                    ignore.sa_sigaction = libc::SIG_IGN;
                    if libc::sigaction(sig, &ignore, &mut old) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    watch.old.push((sig, old));
                }
            }
        }
        Ok(watch)
    }
    pub fn take(&self) -> io::Result<i32> {
        Ok(take(&self.fd)?.ident as i32)
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        for (sig, action) in &self.old {
            unsafe {
                libc::sigaction(*sig, action, ptr::null_mut());
            }
        }
    }
}

pub(super) fn watch(log: &File) -> io::Result<File> {
    let fd = queue()?;
    register(
        &fd,
        libc::EVFILT_VNODE,
        log.as_raw_fd(),
        libc::NOTE_WRITE | REMOVED,
    )?;
    Ok(fd)
}
const REMOVED: u32 = libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_REVOKE;

pub(super) fn log_event(fd: &File) -> io::Result<()> {
    if take(fd)?.fflags & REMOVED != 0 {
        return Err(io::Error::other("job log removed"));
    }
    Ok(())
}

// There is no child subreaper on Darwin. Interactive shells can create new
// process groups (including background groups) in the job's session. Discover
// those while the unreaped session leader still pins the session ID. Never
// signal a stored PID or follow a descendant into a new session.
pub(super) fn kill_session_groups(leader: i32) {
    const PROC_UID_ONLY: u32 = 4;
    unsafe {
        let uid = libc::geteuid();
        let size = libc::proc_listpids(PROC_UID_ONLY, uid, ptr::null_mut(), 0);
        if size <= 0 {
            return;
        }
        let mut pids = vec![0i32; size as usize / size_of::<i32>()];
        let n = libc::proc_listpids(
            PROC_UID_ONLY,
            uid,
            pids.as_mut_ptr().cast(),
            size_of_val(pids.as_slice()) as i32,
        );
        pids.truncate(n.max(0) as usize / size_of::<i32>());
        for pid in pids {
            if pid <= 1 || pid == leader || libc::getsid(pid) != leader {
                continue;
            }
            let group = libc::getpgid(pid);
            if group > 1 && group != leader && libc::getsid(pid) == leader {
                libc::killpg(group, libc::SIGKILL);
            }
        }
    }
}
