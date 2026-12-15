use crate::attachments::Attachment;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};
pub type Request = (usize, Value);
pub enum Update {
    Connected(Value),
    Offline(String),
    Reply(usize, Value),
    Delivery(usize, Value, Value),
}
struct Bridge {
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
fn host_command(program: &str) -> Command {
    if cfg!(target_os = "macos") {
        let mut cmd = Command::new("/usr/bin/ssh");
        cmd.args([
            "-T",
            "-oBatchMode=yes",
            "-oConnectTimeout=6",
            "-oServerAliveInterval=5",
            "-oServerAliveCountMax=2",
            "scape-agent",
            program,
        ]);
        cmd
    } else {
        Command::new(program)
    }
}

fn install_daemon(progress: &async_channel::Sender<String>) -> io::Result<()> {
    let mut child = host_command("python3")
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
        if self.daemon_status.is_some() {
            return;
        }
        let (send, recv) = async_channel::unbounded();
        if let Err(e) = std::thread::Builder::new()
            .name("daemon-update".into())
            .spawn(move || {
                if let Err(e) = install_daemon(&send) {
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
    fn connect() -> io::Result<Self> {
        let mut child = host_command("plywake")
            .arg("bridge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let out = BufReader::new(child.stdout.take().unwrap());
        Ok(Self {
            child,
            out,
            buf: Vec::new(),
        })
    }
    fn call(&mut self, q: &Value) -> io::Result<Value> {
        let input = self.child.stdin.as_mut().unwrap();
        self.buf.clear();
        serde_json::to_writer(&mut self.buf, q)?;
        self.buf.push(b'\n');
        input.write_all(&self.buf)?;
        self.buf.clear();
        if self.out.read_until(b'\n', &mut self.buf)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Bridge disconnected",
            ));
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

pub fn download(path: &str, dest: &mut impl Write, limit: u64) -> io::Result<()> {
    let mut bridge = Bridge::connect()?;
    let mut request = json!({"op":"media","path":path,"offset":0});
    let mut offset = 0u64;
    let mut total = None;
    let mut bytes = Vec::new();
    loop {
        let reply = bridge.call(&request)?;
        if let Some(error) = reply["error"].as_str() {
            return Err(io::Error::other(error.to_owned()));
        }
        let chunk = &reply["ok"];
        let size = chunk["size"]
            .as_u64()
            .ok_or_else(|| io::Error::other("Missing media size"))?;
        if size > limit {
            return Err(io::Error::other("File too large to preview"));
        }
        if *total.get_or_insert(size) != size {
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
            return Ok(());
        }
        request["offset"] = offset.into();
    }
}

fn upload(files: &[Attachment]) -> Result<Vec<Value>, String> {
    let mut bridge = Bridge::connect().map_err(|e| format!("Upload connection: {e}"))?;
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
            match upload(&files) {
                Ok(items) => q["attachments"] = Value::Array(items),
                Err(error) => q["error"] = error.into(),
            }
            let _ = tx.send((pane, q));
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn discover(request: &Value) -> io::Result<Value> {
    Bridge::connect()?.call(request)
}

pub(super) async fn metadata(request: Value) -> Result<Value, String> {
    let (send, recv) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("discovery".into())
        .spawn(move || {
            let _ = send.send_blocking(discover(&request));
        })
        .map_err(|e| e.to_string())?;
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
fn search_worker(updates: async_channel::Sender<Update>) -> mpsc::Sender<Value> {
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        let mut bridge = None;
        while let Ok(mut request) = rx.recv() {
            for newer in rx.try_iter() {
                request = newer;
            }
            let result = (|| -> io::Result<Value> {
                if bridge.is_none() {
                    bridge = Some(Bridge::connect()?);
                }
                bridge.as_mut().unwrap().call(&request)
            })();
            let mut reply = result.unwrap_or_else(|e| {
                bridge = None;
                json!({"error":e.to_string()})
            });
            if !reply["error"].is_null() {
                reply["ok"] = request.clone();
                reply["ok"]["error"] = reply["error"].take();
            }
            if let Some(q) = request["preview_for"].as_str() {
                reply["ok"]["query"] = q.into();
                reply["ok"]["partial"] = true.into();
                reply["ok"]["next"] = Value::Null;
            }
            if updates
                .send_blocking(Update::Reply(crate::live::SESSIONS, reply))
                .is_err()
            {
                break;
            }
        }
    });
    tx
}

pub fn start() -> (mpsc::Sender<Request>, async_channel::Receiver<Update>) {
    let (tx, rx) = mpsc::channel::<Request>();
    let (send, recv) = async_channel::bounded(16);
    std::thread::spawn(move || {
        let titles = search_worker(send.clone());
        let messages = search_worker(send.clone());
        let mut pending = None;
        while !send.is_closed() {
            let result = (|| -> io::Result<()> {
                let mut bridge = Bridge::connect()?;
                let mut hello = bridge.call(&json!({"op":"hello"}))?;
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
                                    let reply = discover(&request)
                                        .unwrap_or_else(|e| json!({"error":e.to_string()}));
                                    let _ = updates.send_blocking(Update::Reply(id, reply));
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
                    let result = if request["error"].is_string() {
                        Ok(json!({"error":request["error"]}))
                    } else {
                        bridge.call(request)
                    };
                    let reply = match result {
                        Ok(v) => v,
                        Err(e) => {
                            if request["key"].is_null() {
                                let _ = send.send_blocking(Update::Reply(
                                    *pane,
                                    json!({"error":e.to_string()}),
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
                        Update::Reply(pane, reply)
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

// Keep slow renders off the desktop RPC queue and reuse SSH connections. A
// broken connection fails that request: never replay an action on reconnect.
type PluginCall = (Value, async_channel::Sender<crate::plugin::Reply>);

pub(super) async fn render_plugin(request: Value) -> crate::plugin::Reply {
    static POOL: std::sync::LazyLock<async_channel::Sender<PluginCall>> =
        std::sync::LazyLock::new(|| {
            let (send, recv) = async_channel::bounded::<PluginCall>(4);
            for _ in 0..2 {
                let calls = recv.clone();
                std::thread::spawn(move || {
                    let mut bridge = None;
                    while let Ok((request, respond)) = calls.recv_blocking() {
                        if respond.is_closed() {
                            continue;
                        }
                        let result = (|| {
                            if bridge.is_none() {
                                bridge = Some(Bridge::connect()?);
                            }
                            bridge.as_mut().unwrap().call(&request)
                        })();
                        let reply = match result {
                            Ok(reply) => crate::plugin::decode(reply),
                            Err(e) => {
                                bridge = None;
                                Err(e.to_string())
                            }
                        };
                        let _ = respond.send_blocking(reply);
                    }
                });
            }
            send
        });
    let (respond, reply) = async_channel::bounded(1);
    POOL.send((request, respond))
        .await
        .map_err(|_| "Plugin workers stopped")?;
    reply.recv().await.map_err(|_| "Plugin worker stopped")?
}
