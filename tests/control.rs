use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Child, Command},
    time::{Duration, Instant},
};

struct Host {
    dir: PathBuf,
    child: Option<Child>,
}
impl Host {
    fn new(suffix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("pw-{}-{suffix}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut host = Self { dir, child: None };
        host.start();
        host
    }
    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_plywake"));
        cmd.current_dir(&self.dir)
            .env("PLYWAKE_HOME", &self.dir)
            .env_remove("PLYWAKE_AGENT")
            .env("PLYWAKE_GATEWAY_URL", "http://127.0.0.1:0")
            .env("PLYWAKE_GATEWAY_TOKEN_FILE", "");
        cmd
    }
    fn start(&mut self) {
        let mut child = self.cmd().arg("serve").spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(8);
        while UnixStream::connect(self.dir.join("server.sock")).is_err() {
            assert!(Instant::now() < end && child.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(5));
        }
        self.child = Some(child);
    }
    fn crash(&mut self) {
        let mut child = self.child.take().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }
    fn db(&self) -> Connection {
        Connection::open(self.dir.join("sessions.db")).unwrap()
    }
    fn request(&self, req: &Value) -> Value {
        let mut s = UnixStream::connect(self.dir.join("server.sock")).unwrap();
        writeln!(s, "{req}").unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
    fn call(&self, args: &[&str], caller: Option<&str>) -> Value {
        let mut cmd = self.cmd();
        if let Some(id) = caller {
            cmd.env("PLYWAKE_AGENT", id);
        }
        let o = cmd.args(args).output().unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout)
            .unwrap_or_else(|_| String::from_utf8(o.stdout).unwrap().into())
    }
    fn root(&self) -> String {
        self.call(&["spawn", "--title", "SEARCH INDEX"], None)["id"]
            .as_str()
            .unwrap()
            .to_string()
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.crash()
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn typed_search_and_dedup_across_reconnect() {
    let mut host = Host::new("search");
    let root = host.root();
    let db = host.db();
    for (kind, text) in [
        ("user", "forget zebra"),
        ("assistant", "zebra recorded"),
        ("tool_call", "read zebra"),
        ("tool", "zebra confidential payload"),
        ("tool_result", "zebra payload"),
        ("output", "zebra transient"),
    ] {
        db.execute(
            "INSERT INTO events(agent,kind,body,time) VALUES(?,?,?,1)",
            (&root, kind, text),
        )
        .unwrap();
    }
    assert_eq!(
        host.call(&["search", "zebra"], None)
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        host.call(&["search", "ze"], None).as_array().unwrap().len(),
        3
    );
    assert_eq!(host.call(&["search", "payload"], None), json!([]));
    assert_eq!(host.call(&["show", "search index"], None)["id"], root);
    let q = json!({"op":"send","key":"stable","args":[root,"hello once"]});
    let accepted = host.request(&q);
    assert_eq!(accepted["ok"]["accepted"], true);
    host.crash();
    host.start();
    assert_eq!(host.request(&q), accepted);
    assert!(
        host.request(&json!({"op":"send","key":"stable","args":[root,"different"]}))["error"]
            .is_string()
    );
    assert_eq!(
        host.call(&["search", "hello once"], None)
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn nested_ownership_and_independent_terminal() {
    let mut h = Host::new("owner");
    let root = h.root();
    assert!(
        !h.cmd()
            .env("PLYWAKE_AGENT", &root)
            .args(["spawn", "-m", "sol"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let spawn = ["spawn", "-m", "astra", "-e", "medium", "--title", "WORKER"];
    let child = h.call(&spawn, Some(&root));
    let id = child["id"].as_str().unwrap();
    let grand = h.call(&spawn, Some(id));
    let leaf = grand["id"].as_str().unwrap();
    h.call(&["title", "NEW TOPIC"], Some(id));
    assert_eq!(h.call(&["list"], Some(&root))[0]["title"], "NEW TOPIC");
    assert_eq!(h.call(&["tree", &root], None).as_array().unwrap().len(), 3);
    assert_eq!(h.call(&["list", "--by", id], Some(&root))[0]["id"], leaf);
    assert_eq!(
        h.call(&["list", "--all"], Some(id))
            .as_array()
            .unwrap()
            .len(),
        3
    );
    h.call(
        &["schedule", "--every", "1h", "--agent", id, "next task"],
        Some(id),
    );
    h.call(
        &[
            "schedule",
            "--cron",
            "*/5 * * * *",
            "--agent",
            leaf,
            "other task",
        ],
        Some(leaf),
    );
    h.call(&["detach", leaf], None);
    let active = h.call(&["job", "run", "sleep 60"], Some(id));
    let detached = h.call(&["job", "pty", "--detach", "cat"], Some(id));
    let pty = detached["id"].as_str().unwrap();
    h.crash();
    h.start();
    h.call(&["job", "resize", pty, "80", "25"], None);
    h.call(&["job", "input", pty, "survived\n"], None);
    h.call(&["kill", &root], None);
    let work = h.call(&["job", "list", "--by", id], None);
    assert_eq!(work.as_array().unwrap().len(), 2);
    assert_eq!(
        h.call(&["job", "status", active["id"].as_str().unwrap()], None)["state"],
        "stopped"
    );
    assert!(
        h.call(&["job", "read", pty], None)["data"]
            .as_str()
            .unwrap()
            .contains("survived")
    );
    h.call(&["job", "stop", pty], None);
    assert_eq!(
        h.call(&["automations", "--by", id], None)[0]["enabled"],
        false
    );
    assert_eq!(
        h.call(&["automations", "--by", leaf], None)[0]["enabled"],
        true
    );
    assert_eq!(h.call(&["show", leaf], None)["state"], "idle");
    assert_eq!(h.call(&["show", id], None)["state"], "killed");
}

#[test]
fn independent_shell_results_and_pipeline_failure() {
    let h = Host::new("batch");
    let id = h.root();
    let call = |parallel| {
        h.call(&["shell",&json!({"parallel":parallel,"commands":[{"command":"false | cat"},{"command":"printf separate; touch second"}]}).to_string()],Some(&id))
    };
    assert_eq!(call(false)["isError"], true);
    assert!(!h.dir.join("second").exists());
    let result = call(true);
    assert_eq!(result["isError"], true);
    assert!(h.dir.join("second").exists());
    assert!(result.to_string().contains("separate"));
}
