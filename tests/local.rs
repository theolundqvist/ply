use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt, symlink},
        net::UnixStream,
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct App(PathBuf);

impl App {
    fn new() -> Self {
        // macOS's TMPDIR can be too long for a Unix socket.
        let root = PathBuf::from("/tmp").join(format!("ply-test-{}", ply::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let app = Self(root.canonicalize().unwrap());
        app.replace();
        app
    }

    fn replace(&self) {
        let temp = self.0.join("replacement");
        fs::copy(env!("CARGO_BIN_EXE_ply"), &temp).unwrap();
        fs::rename(temp, self.0.join("cli")).unwrap();
    }

    fn home(&self) -> PathBuf {
        self.0.join(".ply-local")
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(self.0.join("cli"));
        cmd.env_clear()
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("PLY_HOME", self.home())
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.display()))
            .env("PLY_TITLE_MODEL", "")
            .env("PLY_GATEWAY_TOKEN_FILE", "")
            .env("PLY_GATEWAY_URL", "http://127.0.0.1:0");
        cmd
    }

    fn bridge(&self) -> Child {
        self.command()
            .args(["bridge", "--local"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Query the live socket, not a PID cached before an upgrade.
        let socket = self.home().join("server.sock");
        if !self.home().is_symlink()
            && let Ok(mut s) = UnixStream::connect(&socket)
        {
            let _ = writeln!(s, "{}", json!({"op":"local-daemon"}));
            if let Some(Ok(line)) = BufReader::new(s).lines().next()
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && let Some(pid) = v["ok"]["pid"].as_i64().filter(|n| *n > 1)
            {
                unsafe {
                    libc::kill(pid as i32, libc::SIGTERM);
                }
                for _ in 0..100 {
                    if !socket.exists() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request(child: &mut Child, q: Value) -> Value {
    writeln!(child.stdin.as_mut().unwrap(), "{q}").unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn local_bridge_fails_closed_over_the_protocol() {
    let app = App::new();
    let default = app.0.join(".ply");
    fs::DirBuilder::new().mode(0o700).create(&default).unwrap();
    symlink(&default, app.home()).unwrap();
    let mut bridge = app.bridge();
    let reply = request(&mut bridge, json!({"op":"hello"}));
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("private directory")
    );
    assert!(!bridge.wait().unwrap().success());
    assert_eq!(fs::read_dir(default).unwrap().count(), 0);
}

#[test]
fn local_bridges_share_one_daemon_and_upgrade_only_when_idle() {
    let app = App::new();
    let status = json!({"op":"local-daemon"});
    let mut bridges = (0..5).map(|_| app.bridge()).collect::<Vec<_>>();
    let first = request(&mut bridges[0], status.clone())["ok"].take();
    let pid = first["pid"].as_i64().unwrap() as i32;
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
    let forged = request(
        &mut bridges[0],
        json!({"op":"local-daemon","build":"not-installed"}),
    );
    assert!(forged["error"].is_string());
    for mut bridge in bridges {
        assert_eq!(request(&mut bridge, status.clone())["ok"], first);
        assert!(bridge.wait().unwrap().success());
    }
    let curl = app.0.join("curl");
    fs::write(&curl,r#"#!/bin/sh
case "$*" in */v1/pi/stream*) ;; *) exit 1 ;; esac
cat >/dev/null
command -v ply > "$PLY_HOME/path"
while [ ! -f "$PLY_HOME/release" ]; do sleep .02; done
printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\nok\n</reply>\n<stop/>"}],"stopReason":"stop"}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let spawn = app
        .command()
        .args(["agent", "spawn", "-m", "astra", "--", "test"])
        .output()
        .unwrap();
    let agent: Value = serde_json::from_slice(&spawn.stdout).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while fs::read_to_string(app.home().join("path"))
        .unwrap_or_default()
        .trim()
        != app.home().join("bin/ply").to_str().unwrap()
    {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    app.replace();
    let mut bridge = app.bridge();
    assert_eq!(request(&mut bridge, status.clone())["ok"], first);
    fs::write(app.home().join("release"), "").unwrap();
    let wait = app
        .command()
        .args(["agent", "wait", agent["id"].as_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&wait.stdout).unwrap()["state"],
        "idle"
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let current = request(&mut bridge, status.clone());
        if current["ok"]["pid"] != first["pid"] {
            assert!(current["ok"]["pid"].is_number());
            assert_ne!(current["ok"]["build"], first["build"]);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        request(&mut bridge, json!({"op":"hello"}))["ok"]["protocol"],
        1
    );
    assert!(bridge.wait().unwrap().success());
    assert!(!app.0.join(".ply").exists());
}
