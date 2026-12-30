use super::DisplayFile;
use crate::{
    Result, emit, home,
    process_group::{self, Group},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// Provider cache prefix: keep deployed tool text and shape fixed. Add guidance in prompt::parts.
pub(super) fn schema(streaming: bool) -> Value {
    let parallel = if streaming {
        "Parallel results arrive individually as commands finish, with original index and remaining count. Pending results arrive automatically. Continue independent work; if only waiting for results, send <stop/> alone to resume on completion."
    } else {
        "Parallel commands run independently. Results follow input order."
    };
    json!({
        "name":"shell", "strict":true,
        "description":format!("Fresh Bash (-eo pipefail). Timeout in seconds; 0 is unlimited. Sequential batches stop on failure. {parallel}"),
        "parameters":{
            "type":"object", "additionalProperties":false, "required":["commands","parallel"],
            "properties":{
                "commands":{"type":"array","minItems":1,"items":{
                    "type":"object","additionalProperties":false,"required":["command","timeout","limit"],
                    "properties":{"command":{"type":"string"},"timeout":{"type":"number","minimum":0},
                        "limit":{"type":["integer","null"],"minimum":0,"description":"Characters per stdout/stderr preview. null: 10000; 0: unlimited. Truncated streams show the first and last halves, omitted character count and full file path."}}
                }},
                "parallel":{"type":"boolean"}
            }
        }
    })
}

pub(super) enum Update {
    Yield,
    Output(Value, Vec<Value>),
}

pub(super) struct Batch<'a> {
    pub db: &'a Connection,
    pub agent: &'a str,
    pub cancel: &'a AtomicBool,
    pub id: &'a str,
    pub handoff: Option<i64>,
}

const PREVIEW: usize = 10_000;

fn notice(count: usize, path: &Path) -> String {
    format!("\n[… {count} more chars in {}]\n", path.display())
}

fn output_file(path: &Path) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

pub(super) fn shorten_recorded(body: &mut String) -> Result<()> {
    const RECORDED_BYTES: usize = 16 * 1024;
    if body.len() <= RECORDED_BYTES * 2 {
        return Ok(());
    }
    use sha2::{Digest, Sha256};
    let path = home().join(format!("output-{:x}.log", Sha256::digest(body.as_bytes())));
    if !path.try_exists()? {
        let temp = home().join(format!("output-{}.tmp", crate::id()));
        output_file(&temp)?.write_all(body.as_bytes())?;
        std::fs::rename(temp, &path)?;
    }
    let cut = body.floor_char_boundary(RECORDED_BYTES);
    let omitted = body[cut..].chars().count();
    body.truncate(cut);
    body.push_str(&notice(omitted, &path));
    body.shrink_to_fit();
    Ok(())
}

// Each invalid UTF-8 sequence renders as one replacement character; the spill keeps the raw bytes.
fn preview_bytes(bytes: &[u8], remaining: &mut usize) -> usize {
    let mut end = 0;
    for chunk in bytes.utf8_chunks() {
        let text = chunk.valid();
        if text.len() > *remaining
            && let Some((cut, _)) = text.char_indices().nth(*remaining)
        {
            *remaining = 0;
            return end + cut;
        }
        *remaining -= text.chars().count();
        end += text.len();
        if !chunk.invalid().is_empty() {
            if *remaining == 0 {
                break;
            }
            *remaining -= 1;
            end += chunk.invalid().len();
        }
    }
    end
}

struct Stream {
    pipe: Option<std::fs::File>,
    bytes: Vec<u8>,
    sent: usize,
    processed: usize,
    head_left: usize,
    tail_limit: usize,
    tail_chars: usize,
    spill: Option<(std::fs::File, PathBuf, usize)>,
}

impl Stream {
    fn open(pipe: impl Into<std::os::fd::OwnedFd>, limit: usize) -> io::Result<Self> {
        let fd: std::os::fd::OwnedFd = pipe.into();
        let file = std::fs::File::from(fd);
        let fd = file.as_raw_fd();
        // The child's write end is a different open file description.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            pipe: Some(file),
            bytes: Vec::new(),
            sent: 0,
            processed: 0,
            head_left: if limit == 0 {
                usize::MAX
            } else {
                limit.div_ceil(2)
            },
            tail_limit: limit / 2,
            tail_chars: 0,
            spill: None,
        })
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<()> {
        if let Some(pipe) = &mut self.pipe {
            match pipe.read(buf) {
                Ok(0) => self.pipe = None,
                Ok(n) => self.bytes.extend_from_slice(&buf[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn flush(
        &mut self,
        batch: &Batch<'_>,
        index: usize,
        stream: &str,
        final_chunk: bool,
    ) -> Result<()> {
        let pending = &self.bytes[self.processed..];
        let mut complete = pending.len();
        if !final_chunk {
            for (i, &byte) in pending.iter().enumerate().rev().take(3) {
                if byte & 0xc0 == 0x80 {
                    continue;
                }
                if byte >= 0xc2
                    && std::str::from_utf8(&pending[i..]).is_err_and(|e| e.error_len().is_none())
                {
                    complete = i;
                }
                break;
            }
        }
        let send = |text: &str| {
            emit(
                batch.db,
                batch.agent,
                "output",
                text,
                Some(&json!({"id":batch.id,"index":index,"stream":stream})),
            )
        };
        let end = self.processed + complete;
        let cut = if self.head_left == usize::MAX {
            end
        } else if self.head_left == 0 {
            self.sent
        } else {
            self.sent + preview_bytes(&pending[..complete], &mut self.head_left)
        };
        if cut > self.sent {
            send(&String::from_utf8_lossy(&self.bytes[self.sent..cut]))?;
            self.sent = cut;
        }
        self.tail_chars += self.bytes[self.processed.max(cut)..end]
            .utf8_chunks()
            .map(|chunk| chunk.valid().chars().count() + usize::from(!chunk.invalid().is_empty()))
            .sum::<usize>();
        let mut start = self.processed;
        self.processed = end;
        if self.tail_chars > self.tail_limit && self.spill.is_none() {
            let path = home().join(format!("output-{}-{stream}.log", crate::id()));
            self.spill = Some((output_file(&path)?, path, 0));
            start = 0;
        }
        if let Some((file, path, omitted)) = &mut self.spill {
            file.write_all(&self.bytes[start..end])?;
            // Discard in batches so a large tail isn't moved on every read.
            if final_chunk || self.tail_chars > self.tail_limit * 2 {
                let mut discard = self.tail_chars - self.tail_limit;
                *omitted += discard;
                let len = preview_bytes(&self.bytes[self.sent..end], &mut discard);
                self.bytes.drain(self.sent..self.sent + len);
                self.processed -= len;
                self.tail_chars = self.tail_limit;
            }
            if final_chunk {
                let note = notice(*omitted, path);
                self.bytes.splice(self.sent..self.sent, note.bytes());
            }
        }
        if final_chunk && self.sent < self.bytes.len() {
            send(&String::from_utf8_lossy(&self.bytes[self.sent..]))?;
        }
        Ok(())
    }

    fn take(&mut self) -> String {
        String::from_utf8(std::mem::take(&mut self.bytes))
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }
}

struct Process(Child, Option<Group>);

impl Process {
    fn exited(&self) -> io::Result<bool> {
        // WNOWAIT pins the leader PID until there can be no more group signals.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                self.0.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == -1
            {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    return Ok(false);
                }
                return Err(err);
            }
            Ok(info.si_pid() != 0)
        }
    }

    fn terminate(&self) {
        unsafe {
            libc::kill(-(self.0.id() as libc::pid_t), libc::SIGKILL);
        }
    }

    /// Also stop children that left the process group.
    fn abort(&self) {
        self.terminate();
        if let Some(group) = &self.1 {
            group.kill();
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            self.abort();
            let _ = self.0.wait();
        }
        if let Some(group) = &self.1 {
            group.close();
        }
    }
}

struct Running {
    process: Process,
    index: usize,
    start: Instant,
    last: Instant,
    timeout: Option<Duration>,
    streams: [Stream; 2],
    display: DisplayFile,
    notice: Option<String>,
}

impl Running {
    fn spawn(
        batch: &Batch<'_>,
        seq: i64,
        index: usize,
        command: &str,
        timeout: Option<Duration>,
        limit: usize,
    ) -> Result<Self> {
        let display = DisplayFile::new()?;
        let start = Instant::now();
        let group = Group::shell(batch.agent, seq, index);
        let mut cmd = if let Some(seq) = batch.handoff {
            // An automatic switch authorizes context edits, not arbitrary shell effects.
            let words = shlex::split(command).ok_or("Expected a ply context command")?;
            if !matches!(words.as_slice(), [bin, group, op, ..] if bin == "ply"
                && group == "context"
                && matches!(op.as_str(), "list" | "read" | "meter" | "drop" | "replace" | "--help"))
            {
                return Err(
                    "Only direct ply context commands are available during a model switch".into(),
                );
            }
            let mut cmd = process_group::command(group.as_ref(), std::env::current_exe()?);
            cmd.args(&words[1..]).env("PLY_HANDOFF", seq.to_string());
            cmd
        } else {
            let mut cmd = process_group::command(group.as_ref(), "bash");
            cmd.args(["-eo", "pipefail", "-c", command]);
            cmd
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        let bin = home().join("bin");
        if std::env::split_paths(&path).next().as_ref() != Some(&bin) {
            cmd.env(
                "PATH",
                std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))?,
            );
        }
        let mut notice = None;
        if batch.handoff.is_some() {
            cmd.current_dir(home());
        } else {
            // An earlier command, even in this same batch, may have run `ply agent cwd`.
            let cwd: String =
                batch
                    .db
                    .query_row("SELECT cwd FROM agents WHERE id=?", [batch.agent], |r| {
                        r.get(0)
                    })?;
            let dir = crate::workdir::ensure(&cwd);
            cmd.current_dir(dir.path);
            notice = dir.notice;
        }
        cmd.process_group(0)
            .env("PLY_AGENT", batch.agent)
            .env("PLY_SHELL_SEQ", seq.to_string())
            .env("PLY_HOME", home())
            .env("PLY_DISPLAY_FILE", &display.path)
            .env("PLY_INSPECT_FILE", &display.path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = Process(cmd.spawn()?, group);
        let streams = [
            Stream::open(process.0.stdout.take().unwrap(), limit)?,
            Stream::open(process.0.stderr.take().unwrap(), limit)?,
        ];
        Ok(Self {
            process,
            index,
            start,
            last: start,
            timeout,
            streams,
            display,
            notice,
        })
    }

    fn tick(
        &mut self,
        batch: &Batch<'_>,
        buf: &mut [u8],
        media: &mut Vec<Value>,
    ) -> Result<Option<Value>> {
        let reason = if self.process.exited()? {
            Some("exited")
        } else if batch.cancel.load(Ordering::Relaxed) {
            Some("interrupted")
        } else if self.timeout.is_some_and(|t| self.start.elapsed() >= t) {
            Some("timed_out")
        } else {
            None
        };
        match reason {
            None => (),
            // A background descendant may keep a pipe open. Managed jobs run in their own session.
            Some("exited") => self.process.terminate(),
            Some(_) => self.process.abort(),
        }
        let flush = reason.is_some() || self.last.elapsed() >= Duration::from_millis(50);
        for (stream, name) in self.streams.iter_mut().zip(["stdout", "stderr"]) {
            loop {
                let len = stream.bytes.len();
                stream.read(buf)?;
                if reason.is_none() || len == stream.bytes.len() {
                    break;
                }
            }
            if flush || stream.bytes.len() - stream.processed >= buf.len() {
                stream.flush(batch, self.index, name, reason.is_some())?;
            }
        }
        if flush {
            self.last = Instant::now();
        }
        let Some(reason) = reason else {
            return Ok(None);
        };
        let status = self.process.0.wait()?;
        let mut result = json!({"index":self.index,"status":reason,"exit":status.code(),"signal":status.signal(),"elapsed_ms":self.start.elapsed().as_millis()});
        if reason == "exited"
            && (status.code() == Some(128 + libc::SIGPIPE)
                || status.signal() == Some(libc::SIGPIPE))
        {
            result["hint"] = "Possible SIGPIPE: an early reader exit (e.g. head) can break the upstream pipe and fail the pipeline under pipefail.".into();
        }
        if let Some(notice) = self.notice.take() {
            result["cwd_notice"] = notice.into();
        }
        result["stdout"] = Value::String(self.streams[0].take());
        result["stderr"] = Value::String(self.streams[1].take());
        let before = media.len();
        self.display.collect(batch.db, batch.agent, media)?;
        if media.len() > before {
            result["images"] = json!(before..media.len());
        }
        Ok(Some(result))
    }
}

fn specification(item: &Value) -> Result<(&str, Option<Duration>, usize)> {
    let cmd = item["command"].as_str().ok_or("command must be a string")?;
    let timeout = match item.get("timeout") {
        None => None,
        Some(value) => {
            let seconds = value
                .as_f64()
                .ok_or("timeout must be a number in seconds")?;
            if seconds == 0.0 {
                None
            } else {
                Some(Duration::try_from_secs_f64(seconds)?)
            }
        }
    };
    let limit = match &item["limit"] {
        Value::Null => PREVIEW,
        value => usize::try_from(
            value
                .as_u64()
                .ok_or("limit must be a nonnegative integer or null")?,
        )?,
    };
    Ok((cmd, timeout, limit))
}

fn yield_deadline(command: &str, start: Instant) -> Option<Instant> {
    let (line, _) = command.strip_prefix("# yield ")?.split_once('\n')?;
    let seconds = line.trim().strip_suffix('s')?.parse().ok()?;
    start.checked_add(Duration::try_from_secs_f64(seconds).ok()?)
}

fn failed_command(result: &Value) -> bool {
    result["exit"] != 0 || result["status"] != "exited"
}

fn skip_reason(index: usize, result: &Value) -> String {
    let outcome = match result["status"].as_str() {
        Some("timed_out") => "timed out".to_string(),
        Some("interrupted") => "was interrupted".to_string(),
        Some("spawn_error") => "failed to start".to_string(),
        _ if !result["exit"].is_null() => format!("exited with code {}", result["exit"]),
        _ => format!("was terminated by signal {}", result["signal"]),
    };
    format!("Sequential batch stopped: command at index {index} {outcome}.")
}

impl Batch<'_> {
    fn finished(&self, index: usize, elapsed: &Value) -> Result<()> {
        emit(
            self.db,
            self.agent,
            "shell_end",
            "",
            Some(&json!({"id":self.id,"index":index,"elapsed_ms":elapsed})),
        )?;
        Ok(())
    }
    pub fn run(
        &self,
        args: &Value,
        media: &mut Vec<Value>,
        mut updates: Option<&std::sync::mpsc::Sender<Update>>,
    ) -> Result<Value> {
        let parallel = match args.get("parallel") {
            Some(v) => v.as_bool().ok_or("parallel must be boolean")?,
            None => false,
        };
        let commands = match args.get("commands") {
            Some(v) => v
                .as_array()
                .filter(|v| !v.is_empty())
                .ok_or("commands must be a nonempty array")?
                .as_slice(),
            None => std::slice::from_ref(args),
        };
        let specs = commands
            .iter()
            .map(specification)
            .collect::<Result<Vec<_>>>()?;
        let partial = updates.filter(|_| parallel && specs.len() > 1);
        let mut yield_at: Option<Instant> = None;
        let mut remaining = specs.len();
        let mut results = vec![Value::Null; if partial.is_some() { 1 } else { remaining }];
        let mut stopped = None;
        let mut finish = |index: usize, mut result: Value, media: &mut Vec<Value>| {
            remaining -= 1;
            let error = failed_command(&result);
            if result["status"] == "skipped" {
                result["reason"] = stopped
                    .as_deref()
                    .unwrap_or("Batch interrupted before this command started.")
                    .into();
            } else if error && !parallel && remaining > 0 {
                stopped = Some(skip_reason(index, &result));
            }
            if let Some(tx) = partial
                && remaining > 0
            {
                let mut value = json!({"isError":error,"remaining":remaining});
                value["results"] = Value::Array(vec![result]);
                let _ = tx.send(Update::Output(value, std::mem::take(media)));
            } else {
                results[if partial.is_some() { 0 } else { index }] = result;
            }
            error
        };
        let mut running = Vec::new();
        let mut fds = Vec::new();
        let mut buf = [0; 65536];
        let mut failed = false;
        for (index, (command, timeout, limit)) in specs.into_iter().enumerate() {
            if self.cancel.load(Ordering::Relaxed) || (failed && !parallel) {
                failed |= finish(
                    index,
                    json!({"index":index,"status":"skipped","exit":null,"signal":null,"stderr":"","stdout":""}),
                    media,
                );
            } else {
                let seq = emit(
                    self.db,
                    self.agent,
                    "shell",
                    command,
                    Some(
                        &json!({"id":self.id,"index":index,"parallel":parallel,"timeout":timeout.map_or(0.0, |t| t.as_secs_f64()),"limit":limit}),
                    ),
                )?;
                match Running::spawn(self, seq, index, command, timeout, limit) {
                    Ok(child) => {
                        if updates.is_some()
                            && let Some(at) = yield_deadline(command, child.start)
                        {
                            yield_at = Some(yield_at.map_or(at, |t| t.min(at)));
                        }
                        running.push(child);
                    }
                    Err(err) => {
                        self.finished(index, &Value::Null)?;
                        failed |= finish(
                            index,
                            json!({"index":index,"status":"spawn_error","exit":null,"signal":null,"stderr":err.to_string(),"stdout":""}),
                            media,
                        );
                    }
                }
            }
            if parallel && index + 1 < commands.len() {
                continue;
            }
            while !running.is_empty() {
                fds.clear();
                let mut wait = Duration::from_millis(30);
                if let Some(at) = yield_at {
                    wait = wait.min(at.saturating_duration_since(Instant::now()));
                }
                for child in &running {
                    if let Some(timeout) = child.timeout {
                        wait = wait.min(timeout.saturating_sub(child.start.elapsed()));
                    }
                    for stream in &child.streams {
                        if let Some(file) = &stream.pipe {
                            fds.push(libc::pollfd {
                                fd: file.as_raw_fd(),
                                events: libc::POLLIN,
                                revents: 0,
                            });
                        }
                    }
                }
                if fds.is_empty() {
                    wait = wait.min(Duration::from_millis(2));
                }
                if unsafe {
                    libc::poll(
                        fds.as_mut_ptr(),
                        fds.len() as libc::nfds_t,
                        wait.as_millis() as i32,
                    )
                } < 0
                {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::Interrupted {
                        return Err(err.into());
                    }
                }
                for pos in (0..running.len()).rev() {
                    if let Some(res) = running[pos].tick(self, &mut buf, media)? {
                        let index = running.swap_remove(pos).index;
                        self.finished(index, &res["elapsed_ms"])?;
                        failed |= finish(index, res, media);
                        // Sequential: this command finished. Parallel: the first result already yields.
                        yield_at = None;
                    }
                }
                if yield_at.is_some_and(|at| Instant::now() >= at)
                    && let Some(tx) = updates.take()
                {
                    let _ = tx.send(Update::Yield);
                    yield_at = None;
                }
            }
        }
        let mut value = if partial.is_some() {
            json!({"isError":failed_command(&results[0]),"remaining":0})
        } else {
            json!({"isError":failed})
        };
        value["results"] = Value::Array(results);
        Ok(value)
    }
}
