use crate::Result;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};

static HUB: Mutex<Option<Arc<Hub>>> = Mutex::new(None);

// The installed hub snapshots its registry at startup. Watch metadata only;
// credentials, environment expansion and downstream OAuth all stay in the hub.
#[derive(PartialEq)]
struct Source {
    path: PathBuf,
    script: (u64, i64, i64),
    registry: Option<(u64, i64, i64)>,
}

fn stamp(path: &Path) -> io::Result<(u64, i64, i64)> {
    let m = fs::metadata(path)?;
    Ok((m.ino(), m.ctime(), m.ctime_nsec()))
}

impl Source {
    fn current() -> Result<Self> {
        let path = if let Some(path) = env::var_os("PLYWAKE_MCP_HUB") {
            PathBuf::from(path)
        } else {
            let home = PathBuf::from(env::var_os("HOME").ok_or("HOME missing")?);
            let config = env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            config.join("omp/agent/mcp-hub/hub.ts")
        };
        let script = stamp(&path).map_err(|e| {
            format!(
                "MCP hub {}: {e}; set PLYWAKE_MCP_HUB to the installed hub executable",
                path.display()
            )
        })?;
        let registry = match stamp(&path.with_file_name("servers.json")) {
            Ok(m) => Some(m),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            path,
            script,
            registry,
        })
    }
}

pub(super) struct Hub {
    source: Source,
    pipe: Arc<Pipe>,
    reader: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct State {
    next: u64,
    pending: HashMap<u64, mpsc::Sender<Value>>,
    closed: Option<String>,
}

struct Pipe {
    pid: i32,
    input: Mutex<ChildStdin>,
    state: Mutex<State>,
}

pub(super) fn shared() -> Result<Arc<Hub>> {
    let mut slot = HUB.lock().unwrap();
    let source = Source::current()?;
    if let Some(hub) = slot.as_ref()
        && hub.source == source
        && hub.pipe.state.lock().unwrap().closed.is_none()
    {
        return Ok(Arc::clone(hub));
    }
    // Active calls retain their generation until their replies have arrived.
    slot.take();
    let hub = Arc::new(Hub::start(source)?);
    *slot = Some(Arc::clone(&hub));
    Ok(hub)
}

pub(super) fn shutdown() {
    if let Some(hub) = HUB.lock().unwrap().take() {
        hub.pipe.close("MCP hub stopped".into());
    }
}

impl Hub {
    fn start(source: Source) -> Result<Self> {
        let mut cmd = Command::new(&source.path);
        cmd.process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // A service manager may not have the interactive shell's shebang PATH.
        if let (Some(home), Some(path)) = (env::var_os("HOME"), env::var_os("PATH")) {
            let bin = PathBuf::from(home).join(".bun/bin");
            if !env::split_paths(&path).any(|p| p == bin) {
                cmd.env(
                    "PATH",
                    env::join_paths(env::split_paths(&path).chain([bin]))?,
                );
            }
        }
        #[cfg(target_os = "linux")]
        unsafe {
            let parent = libc::getpid();
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        // Linux parent-death signals follow the spawning thread, not the whole
        // daemon. Spawn from the persistent reader, never a short-lived RPC.
        let (ready, rx) = mpsc::channel();
        let reader = thread::Builder::new()
            .name("mcp-hub".into())
            .spawn(move || {
                let mut child = match cmd.spawn() {
                    Ok(child) => child,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let pipe = Arc::new(Pipe {
                    pid: child.id() as i32,
                    input: Mutex::new(child.stdin.take().unwrap()),
                    state: Mutex::new(State::default()),
                });
                let reason = if ready.send(Ok(Arc::clone(&pipe))).is_ok() {
                    match pipe.read(child.stdout.take().unwrap()) {
                        Ok(()) => {
                            "MCP hub closed stdout; check the installed hub and its PATH".into()
                        }
                        Err(e) => format!("MCP hub transport: {e}"),
                    }
                } else {
                    "MCP client disconnected".into()
                };
                pipe.close(reason);
                let _ = child.wait();
            })?;
        let pipe = rx
            .recv()?
            .map_err(|e| format!("Cannot start MCP hub {}: {e}", source.path.display()))?;
        let hub = Self {
            source,
            pipe,
            reader: Some(reader),
        };
        let init = hub.request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25", "capabilities":{},
                "clientInfo":{"name":"plywake", "version":env!("CARGO_PKG_VERSION")}
            }),
        )?;
        let info = hub.receive(init)?;
        if !info["capabilities"]["tools"].is_object() {
            return Err("MCP hub does not advertise tools".into());
        }
        hub.pipe
            .write(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(hub)
    }

    fn request(&self, method: &str, params: Value) -> Result<mpsc::Receiver<Value>> {
        let (tx, rx) = mpsc::channel();
        let id = {
            let mut state = self.pipe.state.lock().unwrap();
            if let Some(error) = &state.closed {
                return Err(error.clone().into());
            }
            state.next += 1;
            let id = state.next;
            state.pending.insert(id, tx);
            id
        };
        let mut request = json!({"jsonrpc":"2.0", "id":id, "method":method});
        request["params"] = params;
        // Never replay a tools/call after any write: it may have taken effect.
        if let Err(e) = self.pipe.write(&request) {
            self.pipe.close(format!("MCP hub write failed: {e}"));
            return Err(e);
        }
        Ok(rx)
    }

    pub(super) fn call(&self, arguments: Value) -> Result<mpsc::Receiver<Value>> {
        let mut params = json!({"name":"mcp"});
        params["arguments"] = arguments;
        self.request("tools/call", params)
    }

    pub(super) fn receive(&self, rx: mpsc::Receiver<Value>) -> Result<Value> {
        let mut response = rx.recv().map_err(|_| {
            self.pipe
                .state
                .lock()
                .unwrap()
                .closed
                .clone()
                .unwrap_or_else(|| "MCP hub disconnected".into())
        })?;
        if let Some(error) = response.get("error") {
            return Err(error["message"]
                .as_str()
                .unwrap_or("MCP request failed")
                .to_owned()
                .into());
        }
        response
            .get_mut("result")
            .map(Value::take)
            .ok_or_else(|| "Missing MCP result".into())
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.pipe.close("MCP hub stopped".into());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Pipe {
    fn close(&self, reason: String) {
        let mut state = self.state.lock().unwrap();
        if state.closed.is_none() {
            // A private process group contains the hub and its stdio services.
            // Signal only before wait(), while the group leader's PID is ours.
            unsafe {
                libc::killpg(self.pid, libc::SIGKILL);
            }
            state.closed = Some(reason);
            state.pending.clear();
        }
    }

    fn write(&self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.input.lock().unwrap().write_all(&line)?;
        Ok(())
    }

    fn read(&self, output: ChildStdout) -> Result<()> {
        let mut reader = BufReader::new(output);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line)? != 0 {
            let msg: Value = serde_json::from_slice(&line)?;
            line.clear();
            let Some(id) = msg.get("id") else { continue };
            if let Some(method) = msg["method"].as_str() {
                let reply = if method == "ping" {
                    json!({"jsonrpc":"2.0", "id":id, "result":{}})
                } else {
                    json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32601,"message":"Method not found"}})
                };
                self.write(&reply)?;
            } else {
                let id = id.as_u64().ok_or("invalid MCP response id")?;
                if let Some(tx) = self.state.lock().unwrap().pending.remove(&id) {
                    let _ = tx.send(msg);
                }
            }
        }
        Ok(())
    }
}
