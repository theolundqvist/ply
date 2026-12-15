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
}
struct Bridge {
    child: Child,
    out: BufReader<ChildStdout>,
}
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Bridge {
    fn connect() -> io::Result<Self> {
        let mut cmd = if cfg!(target_os = "macos") {
            let mut c = Command::new("/usr/bin/ssh");
            c.args([
                "-T",
                "-oBatchMode=yes",
                "-oConnectTimeout=6",
                "-oServerAliveInterval=5",
                "-oServerAliveCountMax=2",
                "scape-agent",
                "plywake",
            ]);
            c
        } else {
            Command::new("plywake")
        };
        let mut child = cmd
            .arg("bridge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let out = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child, out })
    }
    fn call(&mut self, q: &Value) -> io::Result<Value> {
        let input = self.child.stdin.as_mut().unwrap();
        let mut buf = serde_json::to_vec(q)?;
        buf.push(b'\n');
        input.write_all(&buf)?;
        buf.clear();
        if self.out.read_until(b'\n', &mut buf)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Bridge disconnected",
            ));
        }
        Ok(serde_json::from_slice(&buf)?)
    }
}
pub fn key() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}
pub fn start() -> (mpsc::Sender<Request>, async_channel::Receiver<Update>) {
    let (tx, rx) = mpsc::channel::<Request>();
    let (send, recv) = async_channel::bounded(16);
    std::thread::spawn(move || {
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
                    let reply = match bridge.call(request) {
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
                    if send.send_blocking(Update::Reply(*pane, reply)).is_err() {
                        return Ok(());
                    }
                    pending = None;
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
