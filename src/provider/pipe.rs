use super::{Result, check};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, ChildStdout, Command, Stdio},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

// Pump both directions. An ACP notification can fill stdout while we're sending media.
pub(super) struct Pipe<'a> {
    child: Child,
    reader: BufReader<ChildStdout>,
    cancel: &'a AtomicBool,
    outgoing: Vec<u8>,
    written: usize,
    line: Vec<u8>,
    one_shot: bool,
}

fn nonblocking(fd: i32) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl<'a> Pipe<'a> {
    pub fn spawn(cmd: &mut Command, cancel: &'a AtomicBool) -> Result<Self> {
        check(cancel)?;
        let mut child = cmd
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("launch {}: {e}", cmd.get_program().to_string_lossy()))?;
        let stdout = child.stdout.take().unwrap();
        let pipe = Self {
            child,
            reader: BufReader::new(stdout),
            cancel,
            outgoing: Vec::new(),
            written: 0,
            line: Vec::new(),
            one_shot: false,
        };
        nonblocking(pipe.reader.get_ref().as_raw_fd())?;
        nonblocking(pipe.child.stdin.as_ref().unwrap().as_raw_fd())?;
        Ok(pipe)
    }

    pub fn post(&mut self, data: Vec<u8>) {
        self.outgoing = data;
        self.one_shot = true;
    }

    pub(super) fn send_line(&mut self, mut line: Vec<u8>) {
        line.push(b'\n');
        self.outgoing = line;
    }

    pub fn send(&mut self, packet: &serde_json::Value) -> Result<()> {
        serde_json::to_writer(&mut self.outgoing, packet)?;
        self.outgoing.push(b'\n');
        Ok(())
    }

    pub fn line(&mut self) -> Result<Option<&[u8]>> {
        self.line_with(|_| Ok(()))
    }

    pub(super) fn line_with(
        &mut self,
        mut tick: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<Option<&[u8]>> {
        self.line.clear();
        loop {
            check(self.cancel)?;
            tick(self)?;
            if !self.outgoing.is_empty() {
                let stdin = self.child.stdin.as_mut().ok_or("provider input closed")?;
                match stdin.write(&self.outgoing[self.written..]) {
                    Ok(0) => return Err("provider closed its input".into()),
                    Ok(n) => {
                        self.written += n;
                        if self.written == self.outgoing.len() {
                            self.written = 0;
                            if self.one_shot {
                                self.outgoing = Vec::new();
                                self.child.stdin.take();
                            } else if self.outgoing.capacity() > 1024 * 1024 {
                                self.outgoing = Vec::new();
                            } else {
                                self.outgoing.clear();
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                    Err(e) => return Err(e.into()),
                }
            }
            match self.reader.read_until(b'\n', &mut self.line) {
                Ok(0) if self.line.is_empty() => return Ok(None),
                Ok(_) => return Ok(Some(&self.line)),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
            let input = self
                .child
                .stdin
                .as_ref()
                .filter(|_| !self.outgoing.is_empty());
            let mut fds = [
                libc::pollfd {
                    fd: self.reader.get_ref().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: input.map_or(-1, AsRawFd::as_raw_fd),
                    events: libc::POLLOUT,
                    revents: 0,
                },
            ];
            if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 50) } < 0 {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err.into());
                }
            }
        }
    }

    pub fn finish(&mut self, name: &str) -> Result<()> {
        self.child.stdin.take();
        while self.line()?.is_some() {}
        loop {
            check(self.cancel)?;
            if let Some(status) = self.child.try_wait()? {
                if !status.success() {
                    return Err(format!("{name} exited with {status}").into());
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn interrupt(&mut self, packet: &serde_json::Value) {
        if let Some(mut stdin) = self.child.stdin.take()
            && self.written == 0
        {
            let _ = writeln!(stdin, "{packet}");
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            if !matches!(self.child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Pipe<'_> {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            let _ = self.child.wait();
        }
    }
}
