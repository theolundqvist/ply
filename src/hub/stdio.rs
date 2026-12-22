use crate::Result;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    io::{BufRead, BufReader, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};

pub(super) struct Client {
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

impl Client {
    pub(super) fn start(config: &Value) -> Result<Self> {
        let mut cmd = Command::new(config["command"].as_str().ok_or("Missing MCP command")?);
        cmd.current_dir(env::var_os("HOME").ok_or("HOME missing")?);
        for arg in config["args"].as_array().into_iter().flatten() {
            cmd.arg(super::expand(arg.as_str().ok_or("Invalid MCP argument")?)?);
        }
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
        if let Some(vars) = config["env"].as_object() {
            for (key, value) in vars {
                cmd.env(
                    key,
                    super::expand(value.as_str().ok_or("Invalid MCP environment")?)?,
                );
            }
        }
        #[cfg(target_os = "linux")]
        unsafe {
            use std::io;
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
            .name("mcp-stdio".into())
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
                        Ok(()) => "MCP server closed stdout; check its command and PATH".into(),
                        Err(e) => format!("MCP stdio transport: {e}"),
                    }
                } else {
                    "MCP client disconnected".into()
                };
                pipe.close(reason);
                let _ = child.wait();
            })?;
        let pipe = rx.recv_timeout(super::timeout())??;
        let client = Self {
            pipe,
            reader: Some(reader),
        };
        let info = client.request("initialize", super::initialize())?;
        super::protocol(&info)?;
        client
            .pipe
            .write(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(client)
    }

    pub(super) fn closed(&self) -> bool {
        self.pipe.state.lock().unwrap().closed.is_some()
    }

    pub(super) fn request(&self, method: &str, params: Value) -> Result<Value> {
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
            self.pipe.close(format!("MCP server write failed: {e}"));
            return Err(e);
        }
        match rx.recv_timeout(super::timeout()) {
            Ok(msg) => super::result(msg),
            Err(e) => {
                let mut state = self.pipe.state.lock().unwrap();
                state.pending.remove(&id);
                Err(state
                    .closed
                    .clone()
                    .unwrap_or_else(|| format!("MCP {method}: {e}"))
                    .into())
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.pipe.close("MCP server stopped".into());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Pipe {
    fn close(&self, reason: String) {
        let mut state = self.state.lock().unwrap();
        if state.closed.is_none() {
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
