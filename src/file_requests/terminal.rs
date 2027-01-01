//! Answers a request from any terminal on the host, such as a plain SSH session.
use super::*;
use std::{io::Read, os::fd::AsRawFd};

// Opening /dev/tty also keeps agents out: their commands have no terminal.
struct Terminal {
    file: fs::File,
    saved: libc::termios,
}

impl Terminal {
    fn open() -> Result<Self> {
        let file = fs::File::options()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|_| "Only the user can answer this, from a terminal or a Ply app")?;
        let mut saved = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(file.as_raw_fd(), &mut saved) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        // Canonical mode cuts lines at 4096 bytes. Signals would skip the restore.
        let mut raw = saved;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(file.as_raw_fd(), libc::TCSAFLUSH, &raw) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self { file, saved })
    }

    fn print(&mut self, text: &str) -> Result<()> {
        self.file.write_all(text.as_bytes())?;
        Ok(())
    }

    // A newline followed at once by more input is part of a paste. On macOS,
    // poll() doesn't support /dev/tty.
    fn more(&self) -> bool {
        let fd = self.file.as_raw_fd();
        let mut wait = libc::timeval {
            tv_sec: 0,
            tv_usec: 60_000,
        };
        unsafe {
            let mut ready = std::mem::zeroed::<libc::fd_set>();
            libc::FD_SET(fd, &mut ready);
            let none = std::ptr::null_mut();
            libc::select(fd + 1, &mut ready, none, none, &mut wait) == 1
        }
    }

    fn read(&mut self, lines: bool) -> Result<String> {
        let mut text = vec![];
        let mut byte = [0];
        while self.file.read(&mut byte)? != 0 {
            match byte[0] {
                3 => return Err("Cancelled. Nothing was saved".into()),
                4 => break,
                b'\n' if !lines && !self.more() => break,
                8 | 127 => while text.pop().is_some_and(|b: u8| b & 0xc0 == 0x80) {},
                b => text.push(b),
            }
            if text.len() > TEXT_LIMIT {
                return Err("Paste at most 8 MB, or pass a file".into());
            }
        }
        self.print("\n")?;
        Ok(String::from_utf8(text).map_err(|_| "Expected UTF-8 text")?)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe { libc::tcsetattr(self.file.as_raw_fd(), libc::TCSAFLUSH, &self.saved) };
    }
}

pub(crate) fn fill(args: &[String]) -> Result<Value> {
    let (id, source) = match args {
        [id] => (id, None),
        [id, source] => (id, Some(source)),
        _ => return Err("Expected ply file fill ID [FILE]".into()),
    };
    let mut terminal = Terminal::open()?;
    let requests = rpc(&json!({"op":"file-requests"}))?;
    let ask = requests
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["id"] == id.as_str())
        .ok_or("No such open request. See ply file requests")?;
    let text = |key: &str| plain(ask[key].as_str().unwrap_or_default(), 4096);
    terminal.print(&format!(
        "{} asks you to fill in {}\n",
        text("title"),
        text("path")
    ))?;
    if ask["note"] != "" {
        terminal.print(&format!("{}\n", text("note")))?;
    }
    let mut answer = json!({"op":"file-fill","id":id});
    if let Some(names) = ask["env"].as_array().filter(|names| !names.is_empty()) {
        if source.is_some() {
            return Err("This request asks for variables. Run ply file fill ID".into());
        }
        terminal.print("Input is hidden. Press Enter to skip a value.\n")?;
        for name in names.iter().filter_map(Value::as_str) {
            terminal.print(&format!("{name}: "))?;
            answer["env"][name] = terminal.read(false)?.into();
        }
        return rpc(&answer);
    }
    let Some(source) = source else {
        terminal.print("Paste the contents, then press Ctrl+D. Input is hidden.\n")?;
        answer["text"] = terminal.read(true)?.into();
        return rpc(&answer);
    };
    // Hand the file over like an app's upload, so its size never meets a JSON line.
    let mut file = fs::File::open(source)?;
    let dir = home().join("media");
    fs::create_dir_all(&dir)?;
    let (draft, _) = Draft::write(&dir, 0o600, &mut file)?;
    let upload = Draft(dir.join(crate::id()));
    fs::rename(&draft.0, &upload.0)?;
    answer["upload"] = upload.0.to_str().into();
    answer["name"] = Path::new(source)
        .file_name()
        .and_then(|n| n.to_str())
        .into();
    rpc(&answer)
}
