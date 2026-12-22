use super::{
    Result, log_path, reconcile,
    supervisor::{self, Signals, poll, poll_fd},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, IsTerminal, Read, Seek, SeekFrom, Write},
    os::{fd::AsRawFd, unix::fs::FileExt},
};

pub(super) fn read(db: &Connection, id: &str, cursor: u64) -> Result<Value> {
    let file = File::open(log_path(id))?;
    let snapshot = || {
        db.query_row(
            "SELECT state,code,ended IS NOT NULL FROM jobs WHERE id=?",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i32>>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
    };
    let (mut state, mut code, mut ended) = snapshot()?;
    let mut end = file.metadata()?.len();
    if !ended && cursor == end && file.try_lock_shared().is_ok() {
        reconcile(db, id, false)?;
        (state, code, ended) = snapshot()?;
        end = file.metadata()?.len();
    }
    if cursor > end {
        return Err("job cursor past end of log".into());
    }
    let mut buffer = [0; 65536];
    let n = (end - cursor).min(buffer.len() as u64) as usize;
    file.read_exact_at(&mut buffer[..n], cursor)?;
    let mut data = &buffer[..n];
    if (!ended || cursor + (n as u64) < end)
        && let Err(e) = std::str::from_utf8(data)
        && e.error_len().is_none()
    {
        data = &data[..e.valid_up_to()];
    }
    let next = cursor + data.len() as u64;
    Ok(
        json!({"id":id,"cursor":next,"data":String::from_utf8_lossy(data),"base64":STANDARD.encode(data),"state":state,"code":code,"eof":ended && next==end}),
    )
}

pub(super) fn input(id: &str, bytes: &[u8]) -> Result<Value> {
    supervisor::request(id, supervisor::INPUT, bytes)?;
    Ok(json!({"id":id,"written":bytes.len()}))
}

pub(super) fn input_base64(id: &str, data: &str) -> Result<Value> {
    input(id, &STANDARD.decode(data)?)
}

pub(super) fn eof(id: &str) -> Result<Value> {
    supervisor::request(id, supervisor::EOF, &[])?;
    Ok(json!({"id":id,"written":0}))
}

pub(super) fn resize(id: &str, cols: u16, rows: u16) -> Result<Value> {
    let [a, b] = cols.to_be_bytes();
    let [c, d] = rows.to_be_bytes();
    supervisor::request(id, supervisor::RESIZE, &[a, b, c, d])?;
    Ok(json!({"id":id,"cols":cols,"rows":rows}))
}

pub(super) fn notice_tail(id: &str) -> io::Result<String> {
    const BYTES: usize = 1024;
    const LINES: usize = 8;
    let file = File::open(log_path(id))?;
    let end = file.metadata()?.len();
    let offset = end.saturating_sub(BYTES as u64);
    let mut buf = [0; BYTES];
    let bytes = &mut buf[..(end - offset) as usize];
    file.read_exact_at(bytes, offset)?;
    let mut bytes = &bytes[..];
    while offset > 0 && bytes.first().is_some_and(|b| b & 0xc0 == 0x80) {
        bytes = &bytes[1..];
    }
    let raw = String::from_utf8_lossy(bytes);
    let text = raw.trim_end();
    let line = text
        .rmatch_indices('\n')
        .nth(LINES - 1)
        .map_or(0, |(i, _)| i + 1);
    // Lossy conversion can expand invalid bytes beyond the read limit.
    let start = text.ceil_char_boundary(line.max(text.len().saturating_sub(BYTES)));
    let mut tail = String::with_capacity(text.len() - start);
    let mut chars = text[start..].chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.next_if_eq(&'[').is_some() {
            chars.find(|c| ('@'..='~').contains(c));
        } else if !c.is_control() || matches!(c, '\n' | '\t') {
            tail.push(c);
        }
    }
    Ok(tail)
}

fn tail_start(file: &File, end: u64, mut lines: u64) -> io::Result<u64> {
    if lines == 0 {
        return Ok(end);
    }
    let mut buf = [0; 8192];
    let mut pos = end;
    while pos > 0 {
        let n = pos.min(buf.len() as u64) as usize;
        pos -= n as u64;
        file.read_exact_at(&mut buf[..n], pos)?;
        for i in (0..n).rev() {
            if buf[i] == b'\n' && pos + i as u64 + 1 != end {
                lines -= 1;
                if lines == 0 {
                    return Ok(pos + i as u64 + 1);
                }
            }
        }
    }
    Ok(0)
}

pub(super) fn logs(db: &Connection, id: &str, mut args: &[String]) -> Result<Value> {
    let mut live = false;
    let mut cursor = None;
    let mut tail = None;
    while let Some((arg, rest)) = args.split_first() {
        args = rest;
        match arg.as_str() {
            "--follow" | "-f" => live = true,
            "--cursor" | "--tail" if !args.is_empty() && cursor.is_none() && tail.is_none() => {
                let value = args[0].parse()?;
                if arg == "--cursor" {
                    cursor = Some(value);
                } else {
                    tail = Some(value);
                }
                args = &args[1..];
            }
            _ => {
                return Err(
                    "usage: ply job logs ID [--cursor BYTES | --tail LINES] [--follow]".into(),
                );
            }
        }
    }
    let mut file = File::open(log_path(id))?;
    let end = file.metadata()?.len();
    let cursor = match tail {
        Some(lines) => tail_start(&file, end, lines)?,
        None => cursor.unwrap_or_default(),
    };
    if live {
        return follow(db, id, cursor, false);
    }
    let n = end
        .checked_sub(cursor)
        .ok_or("job cursor past end of log")?;
    file.seek(SeekFrom::Start(cursor))?;
    let mut data = Vec::with_capacity(n as usize);
    file.take(n).read_to_end(&mut data)?;
    Ok(Value::String(String::from_utf8(data).unwrap_or_else(|e| {
        String::from_utf8_lossy(e.as_bytes()).into_owned()
    })))
}

struct Raw(libc::termios);
impl Raw {
    fn enable() -> io::Result<Self> {
        unsafe {
            let mut original = std::mem::zeroed();
            if libc::tcgetattr(0, &mut original) < 0 {
                return Err(io::Error::last_os_error());
            }
            let mut raw = original;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(0, libc::TCSANOW, &raw) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(original))
        }
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
    }
}

fn sync_size(id: &str) -> Result<()> {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(0, libc::TIOCGWINSZ, &mut size) } == 0
        && size.ws_col != 0
        && size.ws_row != 0
    {
        resize(id, size.ws_col, size.ws_row)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn watch(id: &str) -> Result<File> {
    use std::{
        ffi::CString,
        os::{fd::FromRawFd, unix::ffi::OsStrExt},
    };
    let path = CString::new(log_path(id).as_os_str().as_bytes())?;
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let events = unsafe { File::from_raw_fd(fd) };
    if unsafe {
        libc::inotify_add_watch(
            fd,
            path.as_ptr(),
            libc::IN_MODIFY | libc::IN_CLOSE_WRITE | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF,
        )
    } < 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(events)
}

pub(super) fn follow(db: &Connection, id: &str, mut cursor: u64, attach: bool) -> Result<Value> {
    #[cfg(target_os = "linux")]
    let mut events = watch(id)?;
    let log = File::open(log_path(id))?;
    #[cfg(target_os = "macos")]
    let events = super::macos::watch(&log)?;
    if cursor > log.metadata()?.len() {
        return Err("job cursor past end of log".into());
    }
    reconcile(db, id, false)?;
    let (pty, mut ended): (bool, bool) = db.query_row(
        "SELECT pty,ended IS NOT NULL FROM jobs WHERE id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut input = attach && !ended;
    let tty = input && io::stdin().is_terminal();
    let signals = if tty {
        Some(Signals::new(&[
            libc::SIGWINCH,
            libc::SIGINT,
            libc::SIGHUP,
            libc::SIGTERM,
            libc::SIGQUIT,
            libc::SIGTSTP,
        ])?)
    } else {
        None
    };
    let _mode = if tty { Some(Raw::enable()?) } else { None };
    if tty && pty {
        sync_size(id)?;
    }
    let mut stdout = io::stdout().lock();
    let mut bytes = [0; 65536];
    loop {
        let n = log.read_at(&mut bytes, cursor)?;
        if n > 0 {
            stdout.write_all(&bytes[..n])?;
            stdout.flush()?;
            cursor += n as u64;
        } else if ended {
            break;
        }
        let mut fds = [
            poll_fd(events.as_raw_fd(), libc::POLLIN),
            poll_fd(if input { 0 } else { -1 }, libc::POLLIN),
            poll_fd(
                signals.as_ref().map_or(-1, |s| s.fd.as_raw_fd()),
                libc::POLLIN,
            ),
        ];
        // Darwin has no equivalent of IN_CLOSE_WRITE: wake occasionally
        // at EOF to check the writer lock, even if the job is silent.
        let idle = if cfg!(target_os = "macos") { 250 } else { -1 };
        poll(&mut fds, if n > 0 { 0 } else { idle })?;
        #[cfg(target_os = "macos")]
        {
            if fds[0].revents != 0 {
                super::macos::log_event(&events)?;
            }
            if !ended && n == 0 && log.try_lock_shared().is_ok() {
                reconcile(db, id, false)?;
                ended = true;
            }
        }
        #[cfg(target_os = "linux")]
        if fds[0].revents != 0 {
            let count = events.read(&mut bytes)?;
            let mut offset = 0;
            while offset < count {
                let event = unsafe {
                    std::ptr::read_unaligned(
                        bytes.as_ptr().add(offset).cast::<libc::inotify_event>(),
                    )
                };
                offset += std::mem::size_of::<libc::inotify_event>() + event.len as usize;
                if event.mask & (libc::IN_MOVE_SELF | libc::IN_DELETE_SELF | libc::IN_IGNORED) != 0
                {
                    return Err("job log removed".into());
                }
                if event.mask & (libc::IN_CLOSE_WRITE | libc::IN_Q_OVERFLOW) != 0 {
                    reconcile(db, id, false)?;
                    ended =
                        db.query_row("SELECT ended IS NOT NULL FROM jobs WHERE id=?", [id], |r| {
                            r.get(0)
                        })?;
                }
            }
        }
        if ended {
            input = false;
            continue;
        }
        if fds[2].revents != 0 {
            if signals.as_ref().unwrap().take()? != libc::SIGWINCH {
                break;
            }
            if pty {
                sync_size(id)?;
            }
        }
        if fds[1].revents != 0 {
            let n = io::stdin().read(&mut bytes)?;
            if n == 0 {
                if !pty {
                    eof(id)?;
                }
                input = false;
            } else {
                let end = bytes[..n].iter().position(|&b| b == 0x1d).unwrap_or(n);
                if end != 0 {
                    supervisor::request(id, supervisor::INPUT, &bytes[..end])?;
                }
                if end != n {
                    break;
                }
            }
        }
    }
    Ok(Value::Null)
}
