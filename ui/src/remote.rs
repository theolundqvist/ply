use crate::{attachments::Attachment, startup::Transfer, target::Target};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};
pub type Request = (usize, Value);
pub enum Update {
    Connected(Value),
    Offline(String),
    Reply(usize, Value, Option<Transfer>),
    Delivery(usize, Value, Value),
}
pub(super) struct Bridge {
    child: Child,
    out: BufReader<ChildStdout>,
    buf: Vec<u8>,
}
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
pub fn host() -> io::Result<Option<String>> {
    // Pin the configured alias across reconnects and side channels. SSH
    // remains responsible for resolving and authenticating the remote host.
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    if let Some(host) = HOST.get() {
        return Ok(host.clone());
    }
    let host = configured_host()?;
    Ok(HOST.get_or_init(|| host).clone())
}
fn configured_host() -> io::Result<Option<String>> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?;
    let path =
        std::path::PathBuf::from(home)
            .join(".config/ply")
            .join(if cfg!(target_os = "macos") {
                "mac-host"
            } else {
                "host"
            });
    let value = match std::env::var("PLY_HOST") {
        Ok(host) => host,
        Err(_) => match std::fs::read_to_string(path) {
            Ok(host) => host,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        },
    };
    let host = value.trim();
    if host.is_empty() {
        if cfg!(target_os = "macos") {
            return Err(io::Error::other(
                "Set a Linux SSH host with deploy/install-updates.sh --host HOST",
            ));
        }
        return Ok(None);
    }
    if host.starts_with('-')
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.@:-".contains(&c))
    {
        return Err(io::Error::other(
            "Invalid SSH host. Use a host name or SSH alias.",
        ));
    }
    Ok(Some(host.to_owned()))
}

#[cfg(target_os = "macos")]
static RESTARTING: AtomicBool = AtomicBool::new(false);
static CLOSED: AtomicBool = AtomicBool::new(false);

fn control_socket() -> io::Result<std::path::PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?;
    Ok(std::path::PathBuf::from(home).join(".cache/ply/ssh/%C"))
}

// A restart reconnects at once, so the next launch reuses the connection.
#[cfg(target_os = "macos")]
pub fn keep_transport() {
    RESTARTING.store(true, Ordering::Relaxed);
}

// The shared SSH connection outlives its last channel by 30 seconds. Close it
// on quit: macOS keeps Ply in the Dock as running in the background for as
// long as a process it started is alive.
#[cfg(target_os = "macos")]
pub fn disconnect() {
    if RESTARTING.load(Ordering::Relaxed) || CLOSED.swap(true, Ordering::Relaxed) {
        return;
    }
    let (Ok(Some(host)), Ok(socket)) = (host(), control_socket()) else {
        return;
    };
    let Ok(mut child) = Command::new("/usr/bin/ssh")
        .arg("-S")
        .arg(socket)
        .args(["-O", "exit", &host])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    // Local socket request. Never hold up quitting on a stuck connection.
    let deadline = Instant::now() + Duration::from_millis(500);
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn host_command(target: Target, program: &str) -> io::Result<Command> {
    // A late reconnect would start another persistent connection.
    if CLOSED.load(Ordering::Relaxed) {
        return Err(io::Error::other("Ply is quitting"));
    }
    if target.is_mac() {
        if program != "ply" {
            return Err(io::Error::other("This Mac uses the bundled daemon"));
        }
        return target.local_cli();
    }
    if let Some(host) = host()? {
        use std::os::unix::fs::DirBuilderExt;
        let socket = control_socket()?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(socket.parent().unwrap())?;
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.arg("-oControlMaster=auto")
            .arg("-oControlPersist=30s")
            .arg("-S")
            .arg(socket);
        cmd.args([
            "-T",
            "-oCompression=yes",
            "-oBatchMode=yes",
            "-oConnectTimeout=6",
            "-oServerAliveInterval=5",
            "-oServerAliveCountMax=2",
            &host,
            if program == "ply" {
                "~/.local/bin/ply"
            } else {
                program
            },
        ]);
        Ok(cmd)
    } else {
        Ok(Command::new(program))
    }
}

pub(super) fn loopback(url: &str) -> Option<url::Url> {
    let url = url::Url::parse(url).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str()?, "localhost" | "127.0.0.1" | "[::1]"))
    .then_some(url)
}

pub(super) fn forward(link: String) -> io::Result<String> {
    static FORWARDING: Mutex<()> = Mutex::new(());
    let (Some(mut url), Some(host)) = (loopback(&link), host()?) else {
        return Ok(link);
    };
    let remote = url.host_str().unwrap().to_owned();
    let port = url.port_or_known_default().unwrap();
    let addresses: &[IpAddr] = match remote.as_str() {
        "127.0.0.1" => &[IpAddr::V4(Ipv4Addr::LOCALHOST)],
        "[::1]" => &[IpAddr::V6(Ipv6Addr::LOCALHOST)],
        _ => &[
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ],
    };
    let _guard = FORWARDING.lock().unwrap();
    let config = Command::new("/usr/bin/ssh")
        .arg("-S")
        .arg(control_socket()?)
        .args(["-G", &host])
        .output()?;
    let config = String::from_utf8_lossy(&config.stdout);
    let socket = config
        .lines()
        .find_map(|line| line.strip_prefix("controlpath "))
        .ok_or_else(|| io::Error::other("Missing SSH control path"))?;
    // -O also applies LocalForward entries from the user's SSH config.
    let control = |operation: &str, local: Option<u16>| -> io::Result<bool> {
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.args(["-F", "none", "-S", socket, "-O", operation]);
        for &address in addresses {
            if let Some(local) = local {
                let bind = SocketAddr::new(address, local);
                cmd.args(["-L", &format!("{bind}:{remote}:{port}")]);
            }
        }
        Ok(cmd.arg(&host).output()?.status.success())
    };
    if !control("check", None)? {
        return Err(io::Error::other("Cloud is offline"));
    }
    let fallback = 49152 + port % 16376;
    for local in std::iter::once(port).chain(fallback..fallback + 8) {
        control("cancel", Some(local))?;
        // macOS lets a loopback bind shadow another app's wildcard listener.
        let occupied = addresses.iter().any(|&address| {
            let address = SocketAddr::new(address, local);
            TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok()
        });
        if occupied {
            continue;
        }
        if control("forward", Some(local))? {
            if local == port {
                return Ok(link);
            }
            let _ = url.set_port(Some(local));
            return Ok(url.into());
        }
        control("cancel", Some(local))?;
    }
    Err(io::Error::other("No free local port"))
}

fn install_daemon(target: Target, progress: &async_channel::Sender<String>) -> io::Result<()> {
    let mut child = host_command(target, "python3")?
        .args(["-u", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .unwrap()
        .write_all(include_bytes!("../../deploy/update-daemon.py"));
    let mut reported = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(line) = line else { break };
        let _ = progress.send_blocking(line);
        reported = true;
    }
    let status = child.wait()?;
    sent?;
    if !reported || !(status.success() || status.code() == Some(2)) {
        return Err(io::Error::other("check SSH and Python 3 on the host"));
    }
    Ok(())
}

impl crate::Preview {
    pub(super) fn update_daemon(&mut self, cx: &mut gpui::Context<Self>) {
        let target = self.target;
        if target.is_mac() || self.daemon_status.is_some() {
            return;
        }
        let (send, recv) = async_channel::unbounded();
        if let Err(e) = std::thread::Builder::new()
            .name("daemon-update".into())
            .spawn(move || {
                if let Err(e) = install_daemon(target, &send) {
                    let _ = send.send_blocking(format!("Daemon update failed · {e}"));
                }
            })
        {
            self.error = Some(e.to_string().into());
            return;
        }
        self.daemon_status = Some("Checking daemon…".into());
        cx.spawn(async move |view, cx| {
            while let Ok(status) = recv.recv().await {
                let _ = view.update(cx, |v, cx| {
                    v.daemon_status = Some(status.into());
                    cx.notify();
                });
            }
            cx.background_executor()
                .timer(Duration::from_secs(12))
                .await;
            let _ = view.update(cx, |v, cx| {
                v.daemon_status = None;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Bridge {
    pub(super) fn connect(target: Target) -> io::Result<Self> {
        let mut cmd = host_command(target, "ply")?;
        cmd.arg("bridge");
        if target.is_mac() {
            cmd.arg("--local");
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let out = BufReader::new(child.stdout.take().unwrap());
        Ok(Self {
            child,
            out,
            buf: Vec::new(),
        })
    }
    fn read(target: Target, bridge: &mut Option<Self>, request: &Value) -> io::Result<Value> {
        let connection = match bridge {
            Some(connection) => connection,
            None => bridge.insert(Self::connect(target)?),
        };
        let result = connection.call(request);
        if result.is_err() {
            *bridge = None;
        }
        result
    }

    fn call(&mut self, q: &Value) -> io::Result<Value> {
        self.call_bounded(q, u64::MAX)
    }

    pub(super) fn call_bounded(&mut self, q: &Value, limit: u64) -> io::Result<Value> {
        self.call_measured(q, limit, None)
    }

    fn call_measured(
        &mut self,
        q: &Value,
        limit: u64,
        timing: Option<&mut Transfer>,
    ) -> io::Result<Value> {
        let _timing = crate::telemetry::Request::start(q);
        let mut timing = timing.map(|stats| (stats, Instant::now()));
        let input = self.child.stdin.as_mut().unwrap();
        self.buf.clear();
        serde_json::to_writer(&mut self.buf, q)?;
        self.buf.push(b'\n');
        input.write_all(&self.buf)?;
        if let Some((stats, start)) = &mut timing {
            // fill_buf waits for the first chunk without consuming the reply.
            self.out.fill_buf()?;
            stats.first_byte_ms = start.elapsed().as_millis();
        }
        self.buf.clear();
        if self
            .out
            .by_ref()
            .take(limit)
            .read_until(b'\n', &mut self.buf)?
            == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Bridge disconnected",
            ));
        }
        if self.buf.last() != Some(&b'\n') {
            return Err(io::Error::other("Bridge response truncated or too large"));
        }
        if let Some((stats, start)) = timing {
            let received = Instant::now();
            let reply = serde_json::from_slice(&self.buf)?;
            stats.bytes = self.buf.len();
            stats.request_ms = (received - start).as_millis();
            stats.decode_ms = received.elapsed().as_millis();
            return Ok(reply);
        }
        Ok(serde_json::from_slice(&self.buf)?)
    }

    fn upload(&mut self, file: &Attachment, chunk: &mut [u8]) -> io::Result<Value> {
        file.with_reader(|reader, size| {
            let mut q = json!({"op":"upload","name":file.name,"base64":""});
            let mut offset = 0;
            loop {
                let len = (size - offset).min(chunk.len() as u64) as usize;
                reader.read_exact(&mut chunk[..len])?;
                if let Value::String(encoded) = &mut q["base64"] {
                    encoded.clear();
                    STANDARD.encode_string(&chunk[..len], encoded);
                }
                q["offset"] = offset.into();
                offset += len as u64;
                q["final"] = (offset == size).into();
                let mut reply = self.call(&q)?;
                if let Some(error) = reply["error"].as_str() {
                    return Err(io::Error::other(error.to_owned()));
                }
                let result = &mut reply["ok"];
                if offset == size {
                    if !result["path"].is_string() {
                        return Err(io::Error::other("Missing uploaded file path"));
                    }
                    return Ok(result.take());
                }
                if result["offset"] != offset || !result["token"].is_string() {
                    return Err(io::Error::other("Invalid upload cursor"));
                }
                q["token"] = result["token"].take();
            }
        })
    }
}

pub(super) struct Original {
    pub size: u64,
    target: Target,
    pub path: String,
    edges: [Vec<u8>; 2],
}

impl Original {
    pub(super) fn send(&self, mut at: u64, end: u64, out: &mut impl io::Write) -> io::Result<()> {
        let [head, tail] = &self.edges;
        let first = head.len() as u64;
        let last = self.size - tail.len() as u64;
        if at < first {
            let stop = end.min(first);
            out.write_all(&head[at as usize..stop as usize])?;
            at = stop;
        }
        if at < end.min(last) {
            let stop = end.min(last);
            media(
                self.target,
                &self.path,
                out,
                self.size,
                false,
                Some((at, stop - at)),
            )?;
            at = stop;
        }
        if at < end {
            out.write_all(&tail[(at - last) as usize..(end - last) as usize])?;
        }
        Ok(())
    }
}

pub(super) fn media(
    target: Target,
    path: &str,
    dest: &mut impl Write,
    limit: u64,
    preview: bool,
    range: Option<(u64, u64)>,
) -> io::Result<Option<Original>> {
    let mut bridge = Bridge::connect(target)?;
    let mut offset = range.map_or(0, |(start, _)| start);
    let mut request = json!({"op":"media","path":path,"offset":offset,"stream":true,"limit":limit,"preview":preview});
    if let Some((_, len)) = range {
        request["length"] = len.into();
    }
    let mut total = None;
    let mut bytes = Vec::new();
    loop {
        let reply = bridge.call_bounded(&request, 1024 * 1024)?;
        if let Some(error) = reply["error"].as_str() {
            return Err(io::Error::other(error.to_owned()));
        }
        let chunk = &reply["ok"];
        let size = chunk["size"]
            .as_u64()
            .ok_or_else(|| io::Error::other("Missing media size"))?;
        if range.is_some() && size != limit {
            return Err(io::Error::other("Media changed since preview"));
        }
        if size > limit {
            return Err(io::Error::other("File exceeds size limit"));
        }
        if let Some(len) = chunk["stream"].as_u64() {
            let reduced = chunk["preview"] == true;
            let valid = if reduced {
                preview && len < size
            } else {
                len == range.map_or(size, |(_, n)| n) && offset.saturating_add(len) <= size
            };
            if !valid {
                return Err(io::Error::other("Invalid media range"));
            }
            if io::copy(&mut bridge.out.by_ref().take(len), dest)? != len {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Incomplete media transfer",
                ));
            }
            if !reduced {
                return Ok(None);
            }
            let edges = {
                let n = chunk["edge"].as_u64().unwrap_or_default();
                if n > 64 * 1024 || 2 * n > size {
                    return Err(io::Error::other("Invalid video range"));
                }
                let mut edges = [vec![0; n as usize], vec![0; n as usize]];
                for bytes in &mut edges {
                    bridge.out.read_exact(bytes)?;
                }
                edges
            };
            return Ok(Some(Original {
                size,
                target,
                path: path.to_owned(),
                edges,
            }));
        }
        if range.is_some() || *total.get_or_insert(size) != size {
            return Err(io::Error::other("Media changed during download"));
        }
        let encoded = chunk["base64"]
            .as_str()
            .ok_or_else(|| io::Error::other("Missing media data"))?;
        bytes.clear();
        STANDARD
            .decode_vec(encoded, &mut bytes)
            .map_err(io::Error::other)?;
        offset += bytes.len() as u64;
        if chunk["offset"] != offset || offset > size || (bytes.is_empty() && offset < size) {
            return Err(io::Error::other("Invalid media cursor"));
        }
        dest.write_all(&bytes)?;
        if offset == size {
            return Ok(None);
        }
        request["offset"] = offset.into();
    }
}

fn upload(target: Target, files: &[Attachment]) -> Result<Vec<Value>, String> {
    let mut bridge = Bridge::connect(target).map_err(|e| format!("Upload connection: {e}"))?;
    let mut chunk = vec![0; 384 * 1024];
    files
        .iter()
        .map(|file| {
            bridge
                .upload(file, &mut chunk)
                .map_err(|e| format!("Could not upload {}: {e}", file.name))
        })
        .collect()
}

pub fn send(
    target: Target,
    tx: &mpsc::Sender<Request>,
    pane: usize,
    mut q: Value,
    files: &[Attachment],
) -> Result<(), String> {
    if files.is_empty() {
        return tx.send((pane, q)).map_err(|_| "Bridge stopped".into());
    }
    // Keep polling and stop requests live during large transfers. Only enqueue the
    // finished mutation so reconnects replay the same key and remote paths.
    let tx = tx.clone();
    let files = files.to_vec();
    std::thread::Builder::new()
        .name("upload".into())
        .spawn(move || {
            match upload(target, &files) {
                Ok(items) => q["attachments"] = Value::Array(items),
                Err(error) => q["error"] = error.into(),
            }
            let _ = tx.send((pane, q));
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Answers a file request over its own connection. Nothing is queued or retried.
pub(super) async fn answer(
    target: Target,
    mut q: Value,
    file: Option<Attachment>,
) -> Result<(), String> {
    let (send, recv) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("file-request".into())
        .spawn(move || {
            let result = (|| {
                if let Some(file) = &file {
                    let uploaded = upload(target, std::slice::from_ref(file))?;
                    q["upload"] = uploaded[0]["path"].clone();
                    q["name"] = file.source_name().into();
                }
                let reply = discover(target, &q).map_err(|e| e.to_string())?;
                match reply["error"].as_str() {
                    Some(e) => Err(e.to_owned()),
                    None => Ok(()),
                }
            })();
            let _ = send.send_blocking(result);
        })
        .map_err(|e| e.to_string())?;
    recv.recv().await.map_err(|e| e.to_string())?
}

fn discover(target: Target, request: &Value) -> io::Result<Value> {
    Bridge::connect(target)?.call(request)
}

type PageRequest = (Value, async_channel::Sender<io::Result<Value>>);

fn page_worker(target: Target) -> mpsc::Sender<PageRequest> {
    let (tx, rx) = mpsc::channel::<PageRequest>();
    std::thread::spawn(move || {
        let mut bridge = None;
        while let Ok((request, reply)) = rx.recv() {
            if reply.is_closed() {
                continue;
            }
            let result = match request["op"].as_str() {
                Some("account" | "refresh-usage" | "codex-credits") => discover(target, &request),
                Some("quota") if bridge.is_some() => {
                    match Bridge::read(target, &mut bridge, &request) {
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::BrokenPipe
                                    | io::ErrorKind::UnexpectedEof
                                    | io::ErrorKind::ConnectionReset
                            ) =>
                        {
                            Bridge::read(target, &mut bridge, &request)
                        }
                        result => result,
                    }
                }
                _ => Bridge::read(target, &mut bridge, &request),
            };
            let _ = reply.send_blocking(result);
        }
    });
    tx
}

// Each queue holds a persistent bridge. Sharing a queue across
// hosts would route both to the target that initialized it.
#[derive(Default)]
struct PageWorkers {
    analytics: OnceLock<mpsc::Sender<PageRequest>>,
    quota: OnceLock<mpsc::Sender<PageRequest>>,
    pages: OnceLock<mpsc::Sender<PageRequest>>,
}

fn page_queue(target: Target, request: &Value) -> Option<&'static mpsc::Sender<PageRequest>> {
    static CLOUD: LazyLock<PageWorkers> = LazyLock::new(PageWorkers::default);
    static MAC: LazyLock<PageWorkers> = LazyLock::new(PageWorkers::default);
    let workers = match target {
        Target::Cloud => &CLOUD,
        Target::ThisMac => &MAC,
    };
    let queue = match request["op"].as_str()? {
        "analytics" => &workers.analytics,
        "quota" | "account" | "refresh-usage" | "codex-credits" => &workers.quota,
        "plugin-catalog" => &workers.pages,
        "transcript" if request["query"].is_null() && request["tool"].is_null() => &workers.pages,
        _ => return None,
    };
    Some(queue.get_or_init(|| page_worker(target)))
}

pub(super) async fn metadata(target: Target, request: Value) -> Result<Value, String> {
    let (send, recv) = async_channel::bounded(1);
    if let Some(queue) = page_queue(target, &request) {
        queue.send((request, send)).map_err(|e| e.to_string())?;
    } else {
        std::thread::Builder::new()
            .name("discovery".into())
            .spawn(move || {
                let _ = send.send_blocking(discover(target, &request));
            })
            .map_err(|e| e.to_string())?;
    }
    let mut reply = recv
        .recv()
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    match reply["error"].as_str() {
        Some(e) => Err(e.to_owned()),
        None => Ok(reply["ok"].take()),
    }
}

pub fn key() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}
// Separate persistent bridges keep a slow transcript search from holding up
// title matches, sends, or polling. Only the newest queued query matters.
fn search_worker(target: Target, updates: async_channel::Sender<Update>) -> mpsc::Sender<Value> {
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        let mut bridge = None;
        while let Ok(mut request) = rx.recv() {
            for newer in rx.try_iter() {
                request = newer;
            }
            // Older hosts ignore messages_only and return combined hits. Send
            // the plain term so the picker can still select rows with snippets.
            let message_query = request["query"]
                .as_str()
                .and_then(|q| q.strip_prefix("messages:"))
                .map(str::to_owned);
            if let Some(term) = &message_query {
                request["query"] = term.as_str().into();
                request["messages_only"] = true.into();
            }
            let mut reply = Bridge::read(target, &mut bridge, &request)
                .unwrap_or_else(|e| json!({"error":e.to_string()}));
            if !reply["error"].is_null() {
                reply["ok"] = request.clone();
                reply["ok"]["error"] = reply["error"].take();
            }
            if let Some(term) = message_query {
                reply["ok"]["query"] = format!("messages:{term}").into();
            }
            if let Some(q) = request["preview_for"].as_str() {
                reply["ok"]["query"] = q.into();
                reply["ok"]["partial"] = true.into();
                reply["ok"]["next"] = Value::Null;
            }
            if updates
                .send_blocking(Update::Reply(crate::live::SESSIONS, reply, None))
                .is_err()
            {
                break;
            }
        }
    });
    tx
}

pub fn start(target: Target) -> (mpsc::Sender<Request>, async_channel::Receiver<Update>) {
    let (tx, rx) = mpsc::channel::<Request>();
    let (send, recv) = async_channel::bounded(16);
    std::thread::spawn(move || {
        // This is the single owning connection per host. A Mac with the old
        // icon-only updater can be missing our CLI; never run one repair per
        // worker or per reconnect. The package checks and signs the result.
        #[cfg(target_os = "macos")]
        if target.is_mac()
            && let Ok(cli) = target.local_cli()
            && !std::path::Path::new(cli.get_program()).is_file()
        {
            let _ = send.send_blocking(Update::Offline("Installing local tools…".into()));
            if let Err(e) = crate::workspace::repair_local() {
                let _ = send.send_blocking(Update::Offline(e.to_string()));
                // The user can repair the bundle separately without restarting.
                while !send.is_closed() && !std::path::Path::new(cli.get_program()).is_file() {
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        }
        let titles = search_worker(target, send.clone());
        let messages = search_worker(target, send.clone());
        let mut pending = None;
        let mut first_snapshot = true;
        while !send.is_closed() {
            let result = (|| -> io::Result<()> {
                let mut bridge = Bridge::connect(target)?;
                // Preferences can use 4 MiB. Leave room for models and installed plugin names.
                let mut hello = bridge.call_bounded(
                    &json!({"op":"hello","preferences":true,"plugins":cfg!(feature = "plugins")}),
                    8 * 1024 * 1024,
                )?;
                if let Some(reason) = hello["error"].as_str() {
                    return Err(io::Error::other(reason.to_owned()));
                }
                if send
                    .send_blocking(Update::Connected(hello["ok"].take()))
                    .is_err()
                {
                    return Ok(());
                }
                loop {
                    if pending.is_none() {
                        pending = Some(match rx.recv_timeout(Duration::from_secs(2)) {
                            Ok((crate::live::SESSIONS, request)) => {
                                let q = crate::live::s(&request["query"]);
                                let worker = if q.is_empty() || q.starts_with("title:") {
                                    &titles
                                } else {
                                    &messages
                                };
                                let _ = worker.send(request);
                                continue;
                            }
                            Ok((id @ crate::live::CATALOG, request)) => {
                                // Discovery must not block sends, stop requests, or polling.
                                let updates = send.clone();
                                std::thread::spawn(move || {
                                    let reply = discover(target, &request)
                                        .unwrap_or_else(|e| json!({"error":e.to_string()}));
                                    let _ = updates.send_blocking(Update::Reply(id, reply, None));
                                });
                                continue;
                            }
                            Ok(q) => q,
                            Err(RecvTimeoutError::Disconnected) => return Ok(()),
                            Err(RecvTimeoutError::Timeout) => {
                                if send.is_closed() {
                                    return Ok(());
                                }
                                continue;
                            }
                        });
                    }
                    let (pane, request) = pending.as_ref().unwrap();
                    let mut timing = (*pane == crate::live::SNAPSHOT
                        && (first_snapshot || request["defer_usage"] == true))
                        .then(Transfer::default);
                    let result = if request["error"].is_string() {
                        Ok(json!({"error":request["error"]}))
                    } else {
                        bridge.call_measured(request, u64::MAX, timing.as_mut())
                    };
                    let reply = match result {
                        Ok(v) => v,
                        Err(e) => {
                            if request["key"].is_null() {
                                let _ = send.send_blocking(Update::Reply(
                                    *pane,
                                    json!({"error":e.to_string()}),
                                    None,
                                ));
                                pending = None;
                            }
                            return Err(e);
                        }
                    };
                    let (pane, request) = pending.take().unwrap();
                    let update = if pane != crate::import::CONTINUE
                        && matches!(request["op"].as_str(), Some("send" | "spawn"))
                    {
                        Update::Delivery(pane, request, reply)
                    } else {
                        if timing.is_some() && reply["ok"].is_object() {
                            first_snapshot = false;
                        }
                        Update::Reply(pane, reply, timing)
                    };
                    if send.send_blocking(update).is_err() {
                        return Ok(());
                    }
                }
            })();
            match result {
                Ok(()) => break,
                Err(e) => {
                    if send.send_blocking(Update::Offline(e.to_string())).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        }
    });
    (tx, recv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_metadata_queues_are_host_specific() {
        for op in ["analytics", "quota", "plugin-catalog", "transcript"] {
            let request = json!({"op": op});
            let cloud = page_queue(Target::Cloud, &request).unwrap();
            let mac = page_queue(Target::ThisMac, &request).unwrap();
            assert!(!std::ptr::eq(cloud, mac));
            assert!(std::ptr::eq(
                cloud,
                page_queue(Target::Cloud, &request).unwrap()
            ));
            assert!(std::ptr::eq(
                mac,
                page_queue(Target::ThisMac, &request).unwrap()
            ));
        }
    }
}
