#[cfg(target_os = "linux")]
use super::directory;
#[cfg(target_os = "macos")]
pub(super) use super::macos::Signals;
#[cfg(target_os = "macos")]
use super::macos::socket;
use super::{Result, db, finish, home, log_path, now, status};
use crate::process_group::{self, Group};
use rusqlite::{Connection, params};
use std::{
    collections::VecDeque,
    env,
    fs::{self, File},
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            fs::MetadataExt,
            net::{UnixListener, UnixStream},
            process::{CommandExt, ExitStatusExt},
        },
    },
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};

const STOP: u8 = 0;
pub(super) const INPUT: u8 = 1;
pub(super) const RESIZE: u8 = 2;
pub(super) const EOF: u8 = 3;

fn check(value: i32) -> io::Result<i32> {
    if value == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}

// Resolve relative to the directory descriptor, even for homes longer than sun_path.
#[cfg(target_os = "linux")]
fn socket<T>(id: &str, f: impl FnOnce(&str) -> io::Result<T>) -> io::Result<T> {
    let dir = File::open(directory())?;
    f(&format!("/proc/self/fd/{}/{id}.sock", dir.as_raw_fd()))
}

pub(super) fn wake_stop(id: &str) -> Result<()> {
    // The durable stop flag is checked after bind. Before that point there may
    // be no socket; after exit the listener may already have gone away.
    match socket(id, |path| {
        let mut stream = UnixStream::connect(path)?;
        stream.write_all(&[STOP])?;
        #[cfg(target_os = "macos")]
        {
            // Keep the peer connected through accept on Darwin. The supervisor
            // reads to EOF, then closes the stream as it starts stopping.
            stream.shutdown(Shutdown::Write)?;
            // This is a wakeup, not the completion barrier (the log lock is).
            stream.set_read_timeout(Some(Duration::from_secs(1)))?;
            let _ = stream.read(&mut [0]);
        }
        Ok(())
    }) {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::NotConnected
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) fn request(id: &str, op: u8, data: &[u8]) -> Result<()> {
    let mut stream = socket(id, |path| UnixStream::connect(path))?;
    stream.write_all(&[op])?;
    stream.write_all(data)?;
    stream.shutdown(Shutdown::Write)?;
    let mut result = [0];
    stream.read_exact(&mut result)?;
    if result[0] != 0 {
        let mut error = String::new();
        stream.read_to_string(&mut error)?;
        return Err(error.into());
    }
    Ok(())
}

pub(super) fn poll_fd(fd: RawFd, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

pub(super) fn poll(fds: &mut [libc::pollfd], timeout: i32) -> io::Result<()> {
    loop {
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
        if n >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) struct Signals {
    pub fd: OwnedFd,
    old: libc::sigset_t,
}
#[cfg(target_os = "linux")]
impl Signals {
    pub fn new(signals: &[i32]) -> io::Result<Self> {
        unsafe {
            let mut mask = std::mem::zeroed();
            let mut old = std::mem::zeroed();
            libc::sigemptyset(&mut mask);
            for &signal in signals {
                libc::sigaddset(&mut mask, signal);
            }
            let rc = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut old);
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc));
            }
            match check(libc::signalfd(
                -1,
                &mask,
                libc::SFD_CLOEXEC | libc::SFD_NONBLOCK,
            )) {
                Ok(fd) => Ok(Self {
                    fd: OwnedFd::from_raw_fd(fd),
                    old,
                }),
                Err(e) => {
                    libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
                    Err(e)
                }
            }
        }
    }
    pub fn take(&self) -> io::Result<i32> {
        unsafe {
            let mut info: libc::signalfd_siginfo = std::mem::zeroed();
            check(libc::read(
                self.fd.as_raw_fd(),
                (&mut info as *mut libc::signalfd_siginfo).cast(),
                std::mem::size_of_val(&info),
            ) as i32)?;
            Ok(info.ssi_signo as i32)
        }
    }
}
#[cfg(target_os = "linux")]
impl Drop for Signals {
    fn drop(&mut self) {
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.old, std::ptr::null_mut());
        }
    }
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn nonblocking(file: &File) -> io::Result<()> {
    unsafe {
        let fd = file.as_raw_fd();
        let flags = check(libc::fcntl(fd, libc::F_GETFL))?;
        check(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
    }
    Ok(())
}

fn setup(command: &mut Command, pty: bool, cols: u16, rows: u16) -> io::Result<(File, File)> {
    let (output, input) = if pty {
        let (mut master, mut slave) = (-1, -1);
        let (master, slave) = unsafe {
            check(libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::from_mut(&mut winsize(cols, rows)),
            ))?;
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        unsafe {
            check(libc::fcntl(
                master.as_raw_fd(),
                libc::F_SETFD,
                libc::FD_CLOEXEC,
            ))?;
            check(libc::fcntl(
                slave.as_raw_fd(),
                libc::F_SETFD,
                libc::FD_CLOEXEC,
            ))?;
        }
        command
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        if env::var("TERM").map_or(true, |term| term.is_empty() || term == "dumb") {
            command.env("TERM", "xterm-256color");
        }
        (master.try_clone()?, master)
    } else {
        let (output, writer) = io::pipe()?;
        let (reader, input) = io::pipe()?;
        command
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .stdin(reader);
        (
            File::from(OwnedFd::from(output)),
            File::from(OwnedFd::from(input)),
        )
    };
    nonblocking(&output)?;
    nonblocking(&input)?;
    Ok((output, input))
}

// Never reap until the last group signal: the unreaped session leader pins
// the numeric group ID. Interactive shells can create additional foreground
// groups; we clean those up too, without crossing setsid().
struct Session {
    child: Child,
    armed: bool,
}
impl Session {
    fn spawn(command: &mut Command, pty: bool) -> io::Result<Self> {
        let supervisor = unsafe { libc::getpid() };
        unsafe {
            // An inherited SIG_IGN would cause kernel auto-reaping and defeat PID pinning.
            if libc::signal(libc::SIGCHLD, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            check(libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0))?;
            command.pre_exec(move || {
                #[cfg(target_os = "linux")]
                check(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0))?;
                if libc::getppid() != supervisor {
                    return Err(io::Error::from_raw_os_error(libc::ECHILD));
                }
                check(libc::setsid())?;
                if pty {
                    check(libc::ioctl(0, libc::TIOCSCTTY as _, 0))?;
                }
                let mut mask = std::mem::zeroed();
                libc::sigemptyset(&mut mask);
                check(libc::sigprocmask(
                    libc::SIG_SETMASK,
                    &mask,
                    std::ptr::null_mut(),
                ))?;
                for sig in [
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGHUP,
                    libc::SIGTERM,
                    libc::SIGCHLD,
                ] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                Ok(())
            });
        }
        Ok(Self {
            child: command.spawn()?,
            armed: true,
        })
    }
    fn signal(&self, sig: i32) {
        unsafe {
            libc::killpg(self.child.id() as i32, sig);
        }
    }
    #[cfg(target_os = "linux")]
    fn reap_adopted(&self, cleanup: bool) {
        let leader = self.child.id() as i32;
        while let Ok(children) = fs::read_to_string("/proc/thread-self/children") {
            let mut reaped = false;
            for pid in children
                .split_ascii_whitespace()
                .filter_map(|s| s.parse::<i32>().ok())
            {
                if pid == leader {
                    continue;
                }
                // No other thread can reap or recycle these direct children.
                unsafe {
                    let kill = cleanup && libc::getsid(pid) == leader;
                    if kill {
                        libc::kill(pid, libc::SIGKILL);
                    }
                    if libc::waitpid(
                        pid,
                        std::ptr::null_mut(),
                        if kill { 0 } else { libc::WNOHANG },
                    ) == pid
                    {
                        reaped = true;
                    }
                }
            }
            if !cleanup || !reaped {
                break;
            }
        }
    }
    fn wait_exited(&self, flags: i32) -> io::Result<bool> {
        let mut result = unsafe { std::mem::zeroed() };
        loop {
            if unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.child.id(),
                    &mut result,
                    libc::WEXITED | libc::WNOWAIT | flags,
                )
            } == 0
            {
                return Ok(unsafe { result.si_pid() } != 0);
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }
    fn wait(&mut self) -> io::Result<ExitStatus> {
        self.signal(libc::SIGKILL);
        self.wait_exited(0)?;
        #[cfg(target_os = "linux")]
        self.reap_adopted(true);
        #[cfg(target_os = "macos")]
        super::macos::kill_session_groups(self.child.id() as i32);
        self.armed = false;
        self.child.wait()
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.wait();
        }
    }
}

struct Teardown(Option<Group>);
impl Drop for Teardown {
    fn drop(&mut self) {
        if let Some(group) = &self.0 {
            group.kill();
        }
    }
}

struct WriteRequest {
    stream: UnixStream,
    bytes: Vec<u8>,
    sent: usize,
}
struct Console {
    input: Option<File>,
    output: File,
    pty: bool,
    pending: VecDeque<WriteRequest>,
}
fn reply(mut stream: UnixStream, result: io::Result<()>) {
    match result {
        Ok(()) => {
            let _ = stream.write_all(&[0]);
        }
        Err(e) => {
            let _ = write!(stream, "\x01{e}");
        }
    }
}
impl Console {
    fn accept(&mut self, mut stream: UnixStream) -> io::Result<bool> {
        let mut bytes = Vec::new();
        // BSD accept inherits O_NONBLOCK from the listener.
        #[cfg(target_os = "macos")]
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.read_to_end(&mut bytes)?;
        match bytes.as_slice() {
            [STOP] => return Ok(true),
            [RESIZE, a, b, c, d] if self.pty => {
                let size = winsize(u16::from_be_bytes([*a, *b]), u16::from_be_bytes([*c, *d]));
                reply(
                    stream,
                    unsafe {
                        check(libc::ioctl(
                            self.output.as_raw_fd(),
                            libc::TIOCSWINSZ,
                            &size,
                        ))
                    }
                    .map(|_| ()),
                );
            }
            [INPUT] if self.input.is_some() => reply(stream, Ok(())),
            [INPUT, ..] if self.input.is_some() => self.pending.push_back(WriteRequest {
                stream,
                bytes,
                sent: 1,
            }),
            [EOF] if !self.pty && self.input.is_some() && self.pending.is_empty() => {
                self.input.take();
                reply(stream, Ok(()));
            }
            _ => reply(
                stream,
                Err(io::Error::other(
                    "job does not support this terminal operation",
                )),
            ),
        }
        Ok(false)
    }
    fn write_input(&mut self) {
        let Some(input) = &mut self.input else {
            return;
        };
        if let Some(req) = self.pending.front_mut() {
            let result = match input.write(&req.bytes[req.sent..]) {
                Ok(n) => {
                    req.sent += n;
                    if req.sent != req.bytes.len() {
                        return;
                    }
                    Ok(())
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) =>
                {
                    return;
                }
                Err(e) => Err(e),
            };
            reply(self.pending.pop_front().unwrap().stream, result);
        }
    }
    fn read_output(&mut self, log: &mut File, buffer: &mut [u8]) -> io::Result<bool> {
        match self.output.read(buffer) {
            Ok(0) => Ok(false),
            Ok(n) => {
                log.write_all(&buffer[..n])?;
                Ok(true)
            }
            Err(e) if self.pty && e.raw_os_error() == Some(libc::EIO) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

fn monitor(
    session: &mut Session,
    console: &mut Console,
    listener: &UnixListener,
    signals: &Signals,
    log: &mut File,
    mut stopping: bool,
) -> Result<(ExitStatus, bool)> {
    #[cfg(target_os = "linux")]
    let pidfd = unsafe {
        OwnedFd::from_raw_fd(check(
            libc::syscall(libc::SYS_pidfd_open, session.child.id(), 0) as i32,
        )?)
    };
    let mut deadline = None;
    let mut escalated = false;
    let mut output = console.output.as_raw_fd();
    let mut buffer = [0; 65536];
    loop {
        if stopping && deadline.is_none() {
            session.signal(libc::SIGTERM);
            session.signal(libc::SIGCONT);
            deadline = Some(Instant::now() + Duration::from_secs(1));
        }
        let timeout = if let Some(limit) = deadline {
            let left = limit.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if !escalated {
                    session.signal(libc::SIGKILL);
                    #[cfg(target_os = "macos")]
                    super::macos::kill_session_groups(session.child.id() as i32);
                    escalated = true;
                }
                // Keep draining PTY output while the leader exits. Darwin has
                // no pidfd, so don't depend on another SIGCHLD to finish a stop.
                #[cfg(target_os = "macos")]
                if session.wait_exited(libc::WNOHANG)? {
                    break;
                }
                if cfg!(target_os = "macos") { 100 } else { -1 }
            } else {
                left.as_millis() as i32 + 1
            }
        } else {
            -1
        };
        let input = if console.pending.is_empty() {
            -1
        } else {
            console.input.as_ref().unwrap().as_raw_fd()
        };
        let mut fds = [
            #[cfg(target_os = "linux")]
            poll_fd(pidfd.as_raw_fd(), libc::POLLIN),
            #[cfg(target_os = "macos")]
            poll_fd(-1, 0),
            poll_fd(output, libc::POLLIN),
            poll_fd(listener.as_raw_fd(), libc::POLLIN),
            poll_fd(signals.fd.as_raw_fd(), libc::POLLIN),
            poll_fd(input, libc::POLLOUT),
        ];
        poll(&mut fds, timeout)?;
        if fds[0].revents != 0 {
            break;
        }
        if fds[1].revents != 0 {
            match console.read_output(log, &mut buffer) {
                Ok(false) => output = -1,
                Ok(true) => (),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if fds[2].revents != 0
            && let Ok((stream, _)) = listener.accept()
        {
            stopping |= console.accept(stream).unwrap_or(false);
        }
        if fds[3].revents != 0 {
            if signals.take()? == libc::SIGCHLD {
                #[cfg(target_os = "linux")]
                session.reap_adopted(false);
                // The signal watch predates spawn, so even an immediate exit
                // wakes us. Stops and continues can also produce SIGCHLD.
                #[cfg(target_os = "macos")]
                if session.wait_exited(libc::WNOHANG)? {
                    break;
                }
            } else {
                stopping = true;
            }
        }
        if fds[4].revents != 0 {
            console.write_input();
        }
    }
    let status = session.wait()?;
    loop {
        match console.read_output(log, &mut buffer) {
            Ok(true) => (),
            Ok(false) => break,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok((status, stopping))
}

fn execute(
    db: &Connection,
    id: &str,
    caller: &mut UnixStream,
    log: &mut File,
) -> Result<(ExitStatus, bool)> {
    let (cols, rows, argv): (u16, u16, Vec<String>) = serde_json::from_reader(&mut *caller)?;
    let job = status(db, id)?;
    let pty = job["pty"].as_bool().unwrap();
    let mut command = match argv.as_slice() {
        [] => Command::new(job["command"].as_str().unwrap()),
        [cmd] => {
            let mut c = Command::new(env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into()));
            c.args(["-c", cmd]);
            c
        }
        [cmd, args @ ..] => {
            let mut c = Command::new(cmd);
            c.args(args);
            c
        }
    };
    command.current_dir(job["cwd"].as_str().unwrap());
    if let Some(owner) = job["owner"].as_str() {
        command.env("PLY_AGENT", owner);
    } else {
        command.env_remove("PLY_AGENT");
    }
    let root = std::path::absolute(home())?;
    let bin = root.join("bin");
    let path = env::var_os("PATH").unwrap_or_default();
    if env::split_paths(&path).next().as_ref() != Some(&bin) {
        command.env(
            "PATH",
            env::join_paths(std::iter::once(bin).chain(env::split_paths(&path)))?,
        );
    }
    command.env("PLY_HOME", root).env("PLY_JOB", id);
    let signals = Signals::new(&[libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD])?;
    let listener = socket(id, |path| UnixListener::bind(path))?;
    listener.set_nonblocking(true)?;
    let (output, input) = setup(&mut command, pty, cols, rows)?;
    let mut console = Console {
        input: Some(input),
        output,
        pty,
        pending: VecDeque::new(),
    };
    if db.query_row("SELECT stop_requested FROM jobs WHERE id=?", [id], |r| {
        r.get::<_, bool>(0)
    })? {
        return Err("stopped before launch".into());
    }
    // Dropped after the session, to stop descendants that left it.
    let group = Teardown(Group::job(job["owner"].as_str(), id));
    if let Some(group) = &group.0 {
        process_group::attach(&mut command, group);
    }
    process_group::expendable();
    let mut session = Session::spawn(&mut command, pty)?;
    drop(command);
    let stopping=db.query_row("UPDATE jobs SET state='running',pid=?2,started=?3 WHERE id=?1 AND state='starting' RETURNING stop_requested",params![id,session.child.id(),now()],|r|r.get(0))?;
    let _ = caller.write_all(&[1]);
    monitor(
        &mut session,
        &mut console,
        &listener,
        &signals,
        log,
        stopping,
    )
}

pub(super) fn run(id: &str) -> Result<()> {
    if id.len() != 32
        || !id.bytes().all(|c| c.is_ascii_hexdigit())
        || unsafe { libc::getsid(0) != libc::getpid() }
    {
        return Err("invalid job supervisor".into());
    }
    let mut caller = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    caller.peer_addr()?;
    let mut log = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let expected = fs::metadata(log_path(id))?;
    let actual = log.metadata()?;
    if !expected.is_file() || expected.ino() != actual.ino() || expected.dev() != actual.dev() {
        return Err("invalid job log".into());
    }
    log.try_lock()?;
    let db = db()?;
    if !db.query_row("SELECT state='starting' FROM jobs WHERE id=?", [id], |r| {
        r.get::<_, bool>(0)
    })? {
        return Err("job is not starting".into());
    }
    let result = execute(&db, id, &mut caller, &mut log);
    match result {
        Ok((status, stopping)) => {
            let code = status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
            finish(
                &db,
                id,
                if stopping { "stopped" } else { "exited" },
                Some(code),
                None,
            )
        }
        Err(e) => {
            finish(&db, id, "failed", None, Some(&e.to_string()))?;
            let _ = caller.write_all(&[0]);
            Ok(())
        }
    }
}
