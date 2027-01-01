use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Host {
    dir: PathBuf,
    child: Option<Child>,
    title_model: String,
}
impl Host {
    fn new(suffix: &str) -> Self {
        Self::with_title_model(suffix, "")
    }
    fn with_title_model(suffix: &str, title_model: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("pw-{}-{suffix}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut host = Self {
            dir,
            child: None,
            title_model: title_model.into(),
        };
        host.start();
        host
    }
    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ply"));
        cmd.current_dir(&self.dir)
            .env("HOME", self.dir.canonicalize().unwrap())
            .env_remove("XDG_CONFIG_HOME")
            .env("PLY_HOME", &self.dir)
            .env("PASEO_HOME", self.dir.join("paseo-home"))
            .env("PATH", format!("{}:/usr/bin:/bin", self.dir.display()))
            .env_remove("PLY_AGENT")
            .env("PLY_GATEWAY_URL", "http://127.0.0.1:0")
            .env("PLY_GATEWAY_TOKEN_FILE", "")
            .env("PLY_TITLE_MODEL", &self.title_model);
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
    fn wait_for_file(&self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.dir.join(name).exists() {
            assert!(Instant::now() < deadline, "timed out waiting for {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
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
            cmd.env("PLY_AGENT", id);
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
        self.call(&["agent", "spawn", "--title", "SEARCH INDEX"], None)["id"]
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
fn new_chats_recreate_a_missing_folder_or_start_at_home() {
    let host = Host::new("tab-folder-gone");
    let home = host.dir.canonicalize().unwrap();
    fs::write(home.join("file"), "keep").unwrap();
    let gone = home.join("file/gone");
    let lost = home.join("lost/tree");
    assert_eq!(
        host.request(&json!({"op":"hello"}))["ok"]["cwd"],
        json!(home)
    );
    for (key, app, cwd, expected) in [
        ("app", true, &gone, &home),
        ("cli", false, &gone, &home),
        ("lost", false, &lost, &lost),
    ] {
        let mut request = json!({"op":"spawn","key":key,"cwd":cwd,"args":["--title",key]});
        if app {
            request["desktop_pane"] = true.into();
        }
        let receipt = host.request(&request)["ok"].take();
        let notice = receipt["cwd_notice"].as_str().unwrap();
        assert!(notice.contains(cwd.to_str().unwrap()), "{notice}");
        let (stored, told): (String, String) = host
            .db()
            .query_row(
                "SELECT cwd,(SELECT body FROM events WHERE agent=agents.id AND kind='notice') FROM agents WHERE id=?",
                [receipt["id"].as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (stored.as_str(), told.as_str()),
            (expected.to_str().unwrap(), notice)
        );
    }
    assert!(lost.is_dir());
    // A relative directory belongs to the caller, not the daemon.
    let sub = json!({"op":"spawn","key":"sub","cwd":lost,"args":["--cwd","sub","--title","sub"]});
    assert!(host.request(&sub)["ok"]["cwd_notice"].is_string());
    assert!(lost.join("sub").is_dir());
    assert_eq!(fs::read_to_string(home.join("file")).unwrap(), "keep");
}

#[test]
fn a_missing_directory_never_stops_an_agent() {
    let host = Host::new("missing-cwd");
    let home = host.dir.canonicalize().unwrap();
    let curl = home.join("curl");
    fs::write(&curl, r#"#!/bin/sh
cat > "$PLY_HOME/request"
echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(home.join("file"), "keep").unwrap();
    let agent = host.root();
    let point = |cwd: &PathBuf| {
        host.db()
            .execute("UPDATE agents SET cwd=? WHERE id=?", (cwd.to_str(), &agent))
            .unwrap();
    };
    let shell = |command: &str| {
        let batch = json!({"commands":[{"command":command}]}).to_string();
        host.call(&["shell", &batch], Some(&agent))["results"][0].take()
    };

    // A deleted folder, then a link whose target was deleted.
    let folder = home.join("trees/one");
    let target = home.join("targets/two");
    let link = home.join("link");
    std::os::unix::fs::symlink("targets/two", &link).unwrap();
    for (cwd, real) in [(&folder, &folder), (&link, &target)] {
        point(cwd);
        let first = shell("pwd -P");
        assert_eq!(first["exit"], 0, "{first}");
        assert_eq!(first["stdout"], format!("{}\n", real.display()));
        let notice = first["cwd_notice"].as_str().unwrap();
        assert!(notice.contains(cwd.to_str().unwrap()) && notice.contains("empty"));
        assert!(shell("true")["cwd_notice"].is_null());
    }
    assert!(link.is_symlink());

    // A command can delete its own folder and still reach Ply.
    let own = shell(&format!(
        "rmdir '{}'; ply agent status still-here",
        target.display()
    ));
    assert_eq!(own["exit"], 0, "{own}");

    // The model is told once when a turn recreates the folder.
    let ask = |text| {
        host.call(&["agent", "send", &agent, text], None);
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
        fs::read_to_string(home.join("request")).unwrap()
    };
    for text in ["first", "second"] {
        assert_eq!(ask(text).matches("[Ply notice]").count(), 1);
    }
    assert!(target.is_dir());

    // Nothing can be created below a file, so run at home and say so every time.
    let blocked = home.join("file/below");
    point(&blocked);
    for _ in 0..2 {
        let result = shell("pwd -P");
        assert_eq!(result["stdout"], format!("{}\n", home.display()));
        let notice = result["cwd_notice"].as_str().unwrap();
        assert!(notice.contains(&format!("Running in {}", home.display())));
    }
    assert!(ask("third").contains("could not be created"));
    assert_eq!(fs::read_to_string(home.join("file")).unwrap(), "keep");
    point(&home);

    for kind in ["run", "pty"] {
        let cwd = home.join(format!("jobs/{kind}"));
        let path = cwd.to_str().unwrap();
        let job = host.call(
            &["job", kind, "--no-wake", "--cwd", path, "pwd -P"],
            Some(&agent),
        );
        assert!(job["cwd_notice"].as_str().unwrap().contains(path), "{job}");
        let id = job["id"].as_str().unwrap();
        assert_eq!(host.call(&["job", "wait", id], None)["code"], 0);
        let log = host.call(&["job", "logs", id], None).to_string();
        assert!(log.contains("[ply] The working directory"), "{log}");
        assert_eq!(log.matches(path).count(), 2, "{log}");
    }

    let lost = home.join("scheduled");
    let due = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() + 1500;
    let at = due.to_string();
    host.call(
        &[
            "schedule", "add", "--at", &at, "-m", "astra", "-e", "high", "check",
        ],
        None,
    );
    host.db()
        .execute("UPDATE automations SET cwd=?", [lost.to_str()])
        .unwrap();
    host.wait_for_file("scheduled");
    let deadline = Instant::now() + Duration::from_secs(8);
    while !host
        .db()
        .prepare("SELECT 1 FROM agents a JOIN events e ON e.agent=a.id AND e.kind='notice' WHERE a.cwd=?")
        .unwrap()
        .exists([lost.to_str()])
        .unwrap()
    {
        assert!(Instant::now() < deadline, "scheduled agent missing");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn cancel_upload_only_removes_unfinished_bytes() {
    let h = Host::new("cancel-upload");
    let start = || {
        h.request(&json!({"op":"upload","name":"video.mov","base64":"YWJj"}))["ok"]["token"].clone()
    };
    let discard = |token: &Value| h.request(&json!({"op":"upload","cancel":true,"token":token}));
    let a = start();
    let b = start();
    assert!(a.is_string() && b.is_string());
    assert!(discard(&json!("../other"))["error"].is_string());
    assert!(discard(&a)["ok"].is_object());
    let finish = |token: &Value| {
        h.request(&json!({"op":"upload","name":"data.part","token":token,"offset":3,"base64":"ZA==","final":true}))
    };
    assert!(finish(&a)["error"].is_string());
    let completed = finish(&b);
    assert!(discard(&b)["error"].is_string());
    assert_eq!(
        fs::read(completed["ok"]["path"].as_str().unwrap()).unwrap(),
        b"abcd"
    );
    assert_eq!(fs::read_dir(h.dir.join("media")).unwrap().count(), 1);
}

#[test]
fn phone_chats_survive_retries_and_wait_for_desktop_save_without_replacing_drafts() {
    let host = Host::new("phone-chats");
    let phone = || {
        let reply = host.request(&json!({"op":"workspace","mobile":true}));
        serde_json::from_str::<Value>(reply["ok"].as_str().expect("mobile workspace")).unwrap()
    };
    host.request(&json!({"op":"agent-panes","opened":[]}));
    let spawn = |key: &str, target: Value| {
        let request = json!({"op":"spawn","key":key,"mobile_tab":target,"mobile_project":true,
                             "cwd":host.dir,"args":["--title",key]});
        let reply = host.request(&request);
        assert_eq!(host.request(&request), reply);
        reply["ok"]["id"].as_str().unwrap().to_string()
    };
    let first = spawn("Phone", json!("new"));
    let layout = phone();
    assert_eq!(layout["tabs"][0][0], "Phone");
    assert_eq!(layout["panes"]["-1"]["agent"], first);
    assert_eq!(layout["panes"]["-1"]["project"], true);
    assert!(host.request(&json!({"op":"workspace"}))["ok"].is_null());
    let saved = json!({"current":0,"tabs":[["Work",{"Pane":4},4,false],["Draft",{"Pane":5},5,false]],
        "panes":{"4":{"agent":"","cwd":host.dir},"5":{"agent":"","cwd":host.dir,"draft":"unsent"}}});
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    let second = spawn("Blank", json!(4));
    let third = spawn("Draft", json!(5));
    let layout = phone();
    assert_eq!(layout["tabs"].as_array().unwrap().len(), 4);
    assert_eq!(layout["panes"]["4"]["agent"], second);
    assert_eq!(layout["panes"]["5"], saved["panes"]["5"]);
    assert_eq!(layout["panes"]["-3"]["agent"], third);
    let pending =
        host.request(&json!({"op":"desktop","opened":{},"placement_after":0}))["ok"]["placements"]
            .take();
    assert_eq!(pending.as_array().unwrap().len(), 3);
    assert_eq!(pending[1]["data"]["mobile_tab"], 4);
    assert_eq!(pending[1]["data"]["agents"], json!([second]));
    assert_eq!(
        host.db()
            .query_row("SELECT count(*) FROM background_roots", [], |r| r
                .get::<_, usize>(0))
            .unwrap(),
        3
    );
    host.request(
        &json!({"op":"workspace","state":saved.to_string(),"placement_ack":pending[2]["seq"]}),
    );
    assert_eq!(phone(), saved);
}

#[test]
fn mobile_desktop_returns_navigation_layout_and_open_sessions_in_one_reply() {
    let host = Host::new("mobile-desktop");
    assert_eq!(host.call(&["ui", "tabs"], None), json!([]));
    let agent = host.root();
    let terminal = host.root();
    let saved = json!({"current":0,"placement":3,"reads":{"baseline":7},
        "tabs":[["Work",{"Split":{"horizontal":true,"ratio":0.5,"first":{"Pane":0},"second":{"Pane":1}}},0,false]],
        "panes":{"0":{"agent":agent,"cwd":host.dir,"model":"astra","effort":"high","job":null,
            "draft":"secret plan","files":[["a",[0,1],"b"]],"selection":[[0,1],false],"offset":4.0,"page":2},
            "1":{"agent":terminal,"cwd":host.dir,"job":"j1","draft":""}}});
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    let reply =
        host.request(
            &json!({"op":"desktop","mobile_workspace":true,"usage":false,"indicators":[]}),
        )["ok"]
            .take();
    let layout: Value = serde_json::from_str(reply["workspace"].as_str().unwrap()).unwrap();
    assert_eq!(layout["tabs"], saved["tabs"]);
    assert_eq!(
        host.call(&["ui", "tabs"], None),
        json!([{"name":"Work","current":true,"panes":[
            {"pane_id":0,"agent":agent,"title":"SEARCH INDEX","focused":true},{"pane_id":1,"agent":null,"title":null,"focused":false}
        ]}])
    );
    assert_eq!(layout["reads"], saved["reads"]);
    assert_eq!(
        layout["panes"]["0"],
        json!({"agent":agent,"cwd":host.dir,"model":"astra","effort":"high","job":null})
    );
    assert_eq!(layout["panes"]["1"]["job"], "j1");
    let sessions = reply["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], agent);
    assert!(reply["indicators"].is_object());
    assert!(reply.get("usage").is_none());
    assert_eq!(reply["events"], json!({}));
    let hash = reply["workspace_hash"].clone();
    let poll = json!({"op":"desktop","mobile_workspace":true,"usage":false,"workspace_hash":hash});
    let same = host.request(&poll)["ok"].take();
    assert_eq!(same["workspace_unchanged"], true);
    assert!(same.get("workspace").is_none());
    assert_eq!(same["workspace_hash"], hash);
    assert_eq!(same["sessions"], reply["sessions"]);
    let mut renamed = saved.clone();
    renamed["tabs"][0][0] = "Renamed".into();
    host.request(&json!({"op":"workspace","state":renamed.to_string()}));
    let changed = host.request(&poll)["ok"].take();
    assert!(changed.get("workspace_unchanged").is_none());
    assert!(changed["workspace"].as_str().unwrap().contains("Renamed"));
    assert_ne!(changed["workspace_hash"], hash);
    let mut drafted = renamed.clone();
    drafted["panes"]["0"]["draft"] = "another secret".into();
    host.request(&json!({"op":"workspace","state":drafted.to_string()}));
    let poll =
        json!({"op":"desktop","mobile_workspace":true,"workspace_hash":changed["workspace_hash"]});
    assert_eq!(host.request(&poll)["ok"]["workspace_unchanged"], true);
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    let legacy = host.request(&json!({"op":"desktop","opened":{}}))["ok"].take();
    assert!(legacy.get("workspace").is_none());
    let saved = host.request(&json!({"op":"workspace"}))["ok"].take();
    assert!(saved.as_str().unwrap().contains("secret plan"));
}

#[test]
fn mobile_desktop_without_a_saved_layout_reports_none() {
    let host = Host::new("mobile-desktop-empty");
    let reply =
        host.request(&json!({"op":"desktop","mobile_workspace":true,"usage":false}))["ok"].take();
    assert!(reply["workspace"].is_null());
    assert!(reply.as_object().unwrap().contains_key("workspace"));
    assert!(reply["workspace_hash"].is_null());
    assert_eq!(reply["sessions"], json!([]));
}

#[test]
fn mobile_desktop_reports_open_children_for_saved_panes() {
    let host = Host::new("mobile-children");
    let parent = host.root();
    let active = host.call(
        &[
            "agent", "spawn", "-m", "astra", "-e", "high", "--title", "worker", "hi",
        ],
        Some(&parent),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dead = host.call(
        &[
            "agent", "spawn", "-m", "astra", "-e", "high", "--title", "old", "hi",
        ],
        Some(&parent),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.call(&["agent", "kill", &dead], Some(&parent));
    let saved = json!({"current":0,"tabs":[["Work",{"Pane":0},0,false]],
        "panes":{"0":{"agent":parent,"cwd":host.dir}}});
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    let reply = host.request(&json!({
        "op":"desktop","mobile_workspace":true,"mobile_children":true,"usage":false,"indicators":[]
    }))["ok"]
        .take();
    assert_eq!(reply["children"][&parent]["count"], 1);
    assert_eq!(reply["children"][&parent]["running"], json!([active]));
}

#[test]
fn mobile_split_stays_in_the_selected_tab_even_before_desktop_ack() {
    let host = Host::new("phone-split");
    let agent = host.root();
    let saved = json!({"current":0,"tabs":[["Active",{"Pane":0},0,false],["Work",{"Pane":1},1,true]],
        "panes":{"0":{"agent":"","cwd":host.dir,"draft":"leave alone"},"1":{"agent":agent,"cwd":host.dir}}});
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    let split = |key: &str, target: Value| {
        let request = json!({"op":"spawn","key":key,"mobile_tab":{"split":target},
                             "cwd":host.dir,"args":["--title",key]});
        let reply = host.request(&request);
        assert_eq!(host.request(&request), reply);
        reply
    };
    let first = split("First", json!(agent))["ok"]["id"].clone();
    assert!(first.is_string());
    assert!(split("First", json!(0))["error"].is_string());
    let second = split("Second", first.clone())["ok"]["id"].clone();
    let by_id = split("By id", json!(0))["ok"]["id"].clone();
    let closed = split("Closed", json!(999))["ok"]["id"].clone();
    assert!(split("Invalid", json!(-1))["error"].is_string());
    let reply = host.request(&json!({"op":"workspace","mobile":true}));
    let phone: Value = serde_json::from_str(reply["ok"].as_str().unwrap()).unwrap();
    assert_eq!(phone["current"], 0);
    assert_eq!(phone["tabs"].as_array().unwrap().len(), 3);
    assert_eq!(phone["tabs"][1][0], "Work");
    assert_eq!(phone["tabs"][1][2], 1);
    assert_eq!(phone["tabs"][1][3], false);
    let tree = &phone["tabs"][1][1]["Split"];
    assert_eq!(tree["first"]["Pane"], 1);
    assert_eq!(tree["second"]["Split"]["first"]["Pane"], -1);
    assert_eq!(tree["second"]["Split"]["second"]["Pane"], -2);
    assert_eq!(phone["panes"]["-1"]["agent"], first);
    assert_eq!(phone["panes"]["-2"]["agent"], second);
    assert_eq!(phone["panes"]["0"], saved["panes"]["0"]);
    assert_eq!(phone["tabs"][0][1]["Split"]["second"]["Pane"], -3);
    assert_eq!(phone["panes"]["-3"]["agent"], by_id);
    assert_eq!(phone["panes"]["-4"]["agent"], closed);
    assert_eq!(
        host.call(&["ui", "tabs", "work"], None),
        json!([{"name":"Work","current":false,"panes":[
            {"pane_id":1,"agent":agent,"title":"SEARCH INDEX","focused":true},
            {"pane_id":-1,"agent":first,"title":"First","focused":false},
            {"pane_id":-2,"agent":second,"title":"Second","focused":false}
        ]}])
    );
    assert_eq!(host.call(&["ui", "tabs", "Wor"], None), json!([]));
    assert_eq!(
        host.call(&["ui", "tabs"], None)[0]["panes"][0]["agent"],
        Value::Null
    );
    let placements =
        host.request(&json!({"op":"desktop","opened":{},"placement_after":0}))["ok"]["placements"]
            .take();
    assert_eq!(placements.as_array().unwrap().len(), 4);
    assert_eq!(placements[0]["data"]["caller"], agent);
    assert_eq!(placements[0]["data"]["direction"], "right");
    assert!(placements[0]["data"]["tab"].is_null());
    assert_eq!(placements[1]["data"]["mobile_tab"]["split"], first);
    assert_eq!(
        host.request(&json!({"op":"workspace"}))["ok"],
        saved.to_string()
    );
}

#[test]
fn phone_clear_frees_the_pane_for_the_next_chat_and_older_desktops_skip_it() {
    let host = Host::new("phone-clear");
    let (old, other, loose) = (host.root(), host.root(), host.root());
    let saved = json!({"current":0,"tabs":[["Work",{"Split":{"horizontal":true,"ratio":0.5,
        "first":{"Pane":1},"second":{"Pane":2}}},1,false]],"panes":{
        "1":{"agent":old,"cwd":host.dir,"model":"sol","effort":"low","draft":"desktop draft"},
        "2":{"agent":other,"cwd":host.dir}}});
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    let phone = || {
        let reply = host.request(&json!({"op":"workspace","mobile":true}));
        serde_json::from_str::<Value>(reply["ok"].as_str().unwrap()).unwrap()
    };
    assert!(
        host.request(&json!({"op":"clear","key":"agent-clear","caller":other,"args":[old]}))["error"]
            .is_string()
    );
    let clear = |key: &str, id: &str| {
        let request = json!({"op":"clear","key":key,"args":[id]});
        let reply = host.request(&request);
        assert_eq!(host.request(&request), reply);
        assert_eq!(reply["ok"]["id"], id);
    };
    let spawn = |key: &str, target: Value| {
        let request = json!({"op":"spawn","key":key,"mobile_tab":target,"cwd":host.dir,"args":["--title",key]});
        host.request(&request)["ok"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(host.request(&json!({"op":"clear","args":[old]}))["error"].is_string());
    clear("Clear", &old);
    let layout = phone();
    assert_eq!(
        layout["panes"]["1"],
        json!({"agent":"","cleared":old,"cwd":host.dir,"model":"sol","effort":"low"})
    );
    assert_eq!(layout["panes"]["2"], saved["panes"]["2"]);
    let next = spawn("Next", json!({"clear":old}));
    let layout = phone();
    assert_eq!(layout["tabs"], saved["tabs"]);
    assert_eq!(layout["panes"]["1"]["agent"], next);

    clear("Loose", &loose);
    let fresh = spawn("Fresh", json!({"clear":loose}));
    let layout = phone();
    assert_eq!(layout["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(layout["panes"]["-4"]["agent"], fresh);
    let invalid = json!({"op":"spawn","key":"Bad","mobile_tab":{"clear":"zz"},"cwd":host.dir});
    assert!(host.request(&invalid)["error"].is_string());

    let poll = |clears: bool| {
        let mut request = json!({"op":"desktop","opened":{},"placement_after":0});
        if clears {
            request["clear_version"] = 1.into();
        }
        host.request(&request)["ok"]["placements"].take()
    };
    let older = poll(false);
    assert_eq!(older.as_array().unwrap().len(), 2);
    assert_eq!(older[0]["data"]["agents"], json!([next]));
    assert_eq!(older[0]["data"]["tab"], "New tab");
    let newer = poll(true);
    assert_eq!(newer.as_array().unwrap().len(), 4);
    assert_eq!(
        newer[0]["data"],
        json!({"mobile_tab":{"clear":old},"agents":[]})
    );

    let mut cleared = saved.clone();
    cleared["panes"]["1"] = json!({"agent":"","cleared":old,"cwd":host.dir});
    host.request(
        &json!({"op":"workspace","state":cleared.to_string(),"placement_ack":newer[0]["seq"]}),
    );
    assert_eq!(phone()["panes"]["1"]["agent"], next);
}

#[test]
fn phone_closes_and_reopens_chats_without_a_desktop() {
    let host = Host::new("phone-close");
    let (a, b, c) = (host.root(), host.root(), host.root());
    let saved = json!({"current":1,"tabs":[["Work",{"Split":{"horizontal":true,"ratio":0.5,
        "first":{"Pane":1},"second":{"Pane":2}}},2,true],["Solo",{"Pane":3},3,false]],"panes":{
        "1":{"agent":a,"cwd":host.dir},"2":{"agent":b,"cwd":host.dir},"3":{"agent":c,"cwd":host.dir}}});
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    host.request(&json!({"op":"agent-panes","opened":[a,b,c]}));
    let phone = || {
        let reply = host.request(&json!({"op":"workspace","mobile":true}));
        serde_json::from_str::<Value>(reply["ok"].as_str().unwrap()).unwrap()
    };
    let deadline = |id: &str| {
        host.db()
            .query_row(
                "SELECT deadline FROM agent_panes WHERE agent=?",
                [id],
                |r| r.get::<_, Option<i64>>(0),
            )
            .unwrap()
    };
    let change = |op: &str, id: &str, token: &str| {
        let started = Instant::now();
        let reply = host.request(&json!({"op":op,"agent":id,"token":token}));
        assert!(reply["ok"]["queued"].is_i64(), "{reply}");
        assert!(started.elapsed() < Duration::from_secs(5));
    };
    let poll = |closes: bool| {
        let mut request = json!({"op":"desktop","opened":{},"placement_after":0});
        if closes {
            request["close_version"] = 1.into();
        }
        host.request(&request)["ok"]["placements"].take()
    };
    let (one, two) = ("1".repeat(32), "2".repeat(32));
    for op in ["close-chat", "undo-close-chat"] {
        assert!(host.request(&json!({"op":op,"agent":a,"token":""}))["error"].is_string());
    }

    change("close-chat", &b, &one);
    change("close-chat", &c, &two);
    let layout = phone();
    assert_eq!(layout["tabs"], json!([["Work", {"Pane":1}, 1, false]]));
    assert_eq!(layout["panes"], json!({"1":saved["panes"]["1"]}));
    assert_eq!(layout["current"], 0);
    assert!(deadline(&a).is_none() && deadline(&b).is_some() && deadline(&c).is_some());

    // Undo restores the exact layout and stops the countdown.
    change("undo-close-chat", &b, &one);
    assert!(deadline(&b).is_none());
    assert_eq!(phone()["tabs"], json!([saved["tabs"][0]]));
    // So does messaging the chat before the desktop has seen the close.
    host.call(&["agent", "send", &c, "Still needed"], None);
    assert!(deadline(&c).is_none());
    assert_eq!(phone(), saved);

    // An older desktop skips the close and cannot acknowledge it away.
    change("close-chat", &b, &one);
    let older = poll(false);
    assert_eq!(older.as_array().unwrap().len(), 2);
    host.call(&["ui", "open", &a], None);
    let last = poll(false)[2]["seq"].clone();
    host.request(&json!({"op":"workspace","state":saved.to_string(),"placement_ack":last}));
    assert_eq!(phone()["tabs"][0], json!(["Work", {"Pane":1}, 1, false]));
    let newer = poll(true);
    assert_eq!(newer.as_array().unwrap().len(), 1);
    assert_eq!(
        newer[0]["data"],
        json!({"mobile_tab":{"close":b,"token":one},"agents":[]})
    );

    // After the desktop saves the close, undo brings the chat back as a tab.
    host.request(
        &json!({"op":"workspace","state":phone().to_string(),"placement_ack":newer[0]["seq"],"close_version":1}),
    );
    assert_eq!(poll(true), json!([]));
    change("undo-close-chat", &b, &one);
    let layout = phone();
    assert_eq!(layout["tabs"].as_array().unwrap().len(), 3);
    assert!(
        layout["panes"]
            .as_object()
            .unwrap()
            .values()
            .any(|p| p["agent"] == b)
    );
    assert_eq!(poll(false)[0]["data"]["tab"], "New tab");
}

#[test]
fn phone_close_stops_a_chat_the_desktop_never_opened() {
    let host = Host::new("phone-close-new");
    let id = host.request(&json!({"op":"spawn","key":"New","mobile_tab":"new","cwd":host.dir,"args":["--title","New"]}))
        ["ok"]["id"].as_str().unwrap().to_owned();
    host.request(&json!({"op":"close-chat","agent":id,"token":"3".repeat(32)}));
    let phone = host.request(&json!({"op":"workspace","mobile":true}));
    let layout: Value = serde_json::from_str(phone["ok"].as_str().unwrap()).unwrap();
    assert_eq!(layout, json!({"tabs":[],"panes":{},"current":0}));
    host.db()
        .execute("UPDATE agent_panes SET deadline=1 WHERE agent=?", [&id])
        .unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let state: String = host
            .db()
            .query_row("SELECT state FROM agents WHERE id=?", [&id], |r| r.get(0))
            .unwrap();
        if state == "killed" {
            break;
        }
        assert!(Instant::now() < end, "{state}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn phone_renames_a_desktop_tab_and_older_desktops_skip_it() {
    let host = Host::new("phone-rename");
    let (a, b) = (host.root(), host.root());
    let saved = json!({"current":0,"tabs":[["Work",{"Split":{"horizontal":true,"ratio":0.5,
        "first":{"Pane":1},"second":{"Pane":2}}},1,false],["Other",{"Pane":3},3,false]],"panes":{
        "1":{"agent":a,"cwd":host.dir},"2":{"agent":b,"cwd":host.dir},"3":{"agent":"","cwd":host.dir}}});
    host.request(&json!({"op":"workspace","state":saved.to_string()}));
    for bad in [
        json!({"pane":-1,"title":"X"}),
        json!({"pane":2,"title":" "}),
        json!({"pane":2,"title":"a\nb"}),
    ] {
        let mut request = bad;
        request["op"] = "rename-tab".into();
        assert!(host.request(&request)["error"].is_string());
    }
    let reply = host.request(&json!({"op":"rename-tab","pane":2,"title":"  Database  "}));
    assert!(reply["ok"]["queued"].is_i64());
    let phone = host.request(&json!({"op":"workspace","mobile":true}));
    let layout: Value = serde_json::from_str(phone["ok"].as_str().unwrap()).unwrap();
    assert_eq!(layout["tabs"][0][0], "Database");
    assert_eq!(layout["tabs"][1][0], "Other");

    let poll = |renames: bool| {
        let mut request = json!({"op":"desktop","opened":{},"placement_after":0});
        if renames {
            request["rename_version"] = 1.into();
        }
        host.request(&request)["ok"]["placements"].take()
    };
    assert_eq!(poll(false), json!([]));
    let newer = poll(true);
    assert_eq!(
        newer[0]["data"],
        json!({"mobile_tab":{"rename":2},"title":"Database","agents":[]})
    );
    let mut renamed = saved.clone();
    renamed["tabs"][0][0] = "Database".into();
    host.request(
        &json!({"op":"workspace","state":renamed.to_string(),"placement_ack":newer[0]["seq"]}),
    );
    assert_eq!(poll(true), json!([]));
}

#[test]
fn tmux_commands_move_only_named_agents_in_order() {
    let host = Host::new("tmux-panes");
    let root = host.root();
    let m = host.root();
    let n = host.root();
    let a = host.root();
    let b = host.root();
    let call = |args: &[&str]| host.call(args, Some(&root));
    let tab = call(&["break-pane", "-n", "DB", "-s", &m]);
    assert_eq!(tab["agents"], json!([m]));
    assert_eq!(tab["tab"], "DB");
    call(&["join-pane", "-v", "-s", &n, "-t", &m]);
    call(&["join-pane", "-bh", "-s", &a, "-t", &m]);
    call(&["join-pane", "-s", &b, "-t", &a]);
    call(&["split-window", "-b", "-v", "-t", &n]);
    call(&["new-window", "-n", "Notes"]);
    let requests =
        host.request(&json!({"op":"desktop","opened":{},"placement_after":0}))["ok"]["placements"]
            .take();
    assert_eq!(requests.as_array().unwrap().len(), 6);
    for (i, (src, dst, dir)) in [(&n, &m, "down"), (&a, &m, "left"), (&b, &a, "down")]
        .into_iter()
        .enumerate()
    {
        let data = &requests[i + 1]["data"];
        assert_eq!(data["agents"], json!([src]));
        assert_eq!(data["caller"], *dst);
        assert_eq!(data["direction"], dir);
    }
    assert_eq!(requests[4]["data"]["direction"], "up");
    assert_eq!(requests[4]["data"]["agents"], json!([]));
    assert_eq!(requests[5]["data"]["tab"], "Notes");
    assert!(
        !host
            .cmd()
            .args(["join-pane", "-hv", "-s", &m, "-t", &n])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn spawn_help_and_discovery_explain_parentage_without_spawning() {
    let host = Host::new("spawn-help");
    let help = host.call(&["agent", "spawn", "--help"], None);
    assert_eq!(help, host.call(&["help", "agent", "spawn"], None));
    assert_eq!(help, host.call(&["agent", "spawn", "-h"], None));
    assert_eq!(help, host.call(&["agent", "spawn", "help"], None));
    let rows = host.call(&["--help", "spawn"], None);
    let usage = rows
        .as_str()
        .unwrap()
        .lines()
        .find(|r| r.starts_with("ply agent spawn "))
        .unwrap();
    assert_eq!(
        help,
        host.call(&["agent", "spawn", "-m", "astra", "--help"], None)
    );
    for term in [
        "background subagent",
        "hidden",
        "--root",
        "independent root",
        "--pane",
        "parentage",
    ] {
        assert!(usage.contains(term), "{term}");
        assert!(help.as_str().unwrap().contains(term), "{term}");
    }
    assert!(!usage.contains("--detach"));
    assert_eq!(
        host.call(&["agent", "send", "--help"], None),
        host.call(&["help", "agent", "send"], None)
    );
    for (op, args) in [
        ("spawn", vec!["--pane", "--right"]),
        ("spawn", vec!["--queue"]),
        ("spawn", vec!["--from", "self"]),
        ("send", vec!["self", "--queue", "--interrupt", "hello"]),
    ] {
        let reply = host.request(&json!({"op":op,"args":args,"key":"invalid"}));
        assert!(reply["error"].as_str().unwrap().contains("--"));
    }
    let layout = host.call(&["ui", "tab", "--help"], None);
    assert!(
        host.call(&["--help", "tab"], None)
            .as_str()
            .unwrap()
            .contains("ply ui tab")
    );
    assert!(
        layout
            .as_str()
            .unwrap()
            .contains("never selects an existing tab")
    );
    assert!(!host.dir.join("bin/agent").is_symlink());
    assert_eq!(host.call(&["agent", "list", "--all"], None), json!([]));
}

#[test]
fn spawn_root_is_independent_of_notifications_and_pane_placement() {
    let host = Host::new("spawn-root");
    let caller = host.root();
    let spawn = |flags: &[&str]| {
        let mut args = vec!["agent", "spawn", "-m", "astra", "-e", "high"];
        args.extend_from_slice(flags);
        let spawned = host.call(&args, Some(&caller));
        let agent = host.call(&["agent", "show", spawned["id"].as_str().unwrap()], None);
        assert_eq!(agent["creator"], caller);
        agent
    };
    let child = spawn(&["--notify"]);
    assert_eq!(child["parent"], caller);
    let root = spawn(&["--root", "--notify", "--down"]);
    assert!(root["parent"].is_null());
    let subscriptions: i64 = host
        .db()
        .query_row(
            "SELECT count(*) FROM subscriptions WHERE owner=? AND target IN (?,?)",
            [
                &caller,
                child["id"].as_str().unwrap(),
                root["id"].as_str().unwrap(),
            ],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(subscriptions, 2);
    let placements =
        host.request(&json!({"op":"desktop","opened":{},"placement_after":0}))["ok"]["placements"]
            .take();
    assert_eq!(placements.as_array().unwrap().len(), 1);
    assert_eq!(placements[0]["data"]["agents"], json!([root["id"]]));
    assert_eq!(placements[0]["data"]["direction"], "down");
    host.call(&["agent", "kill", &caller], None);
    let state = |agent: &Value| {
        host.call(&["agent", "show", agent["id"].as_str().unwrap()], None)["state"].take()
    };
    assert_eq!(state(&child), "killed");
    assert_eq!(state(&root), "idle");
}

#[test]
fn directional_panes_and_main_chat_layouts_keep_ownership() {
    let host = Host::new("splits");
    let root = host.root();
    let anchor = host.root();
    let worker = host.call(
        &[
            "agent", "spawn", "-m", "astra", "-e", "high", "--right", "--from", &anchor,
        ],
        Some(&root),
    );
    let id = worker["id"].as_str().unwrap();
    assert_eq!(host.call(&["agent", "show", id], None)["parent"], root);
    host.call(&["ui", "split", "down", id, "--from", &anchor], Some(&root));
    host.call(&["ui", "split", "right"], Some(&root));
    let bad = host.request(&json!({"op":"pane","key":"bad","args":["--right","--down"]}));
    assert!(bad["error"].is_string());
    let tab = host.call(
        &[
            "ui", "tab", "--title", "Review", "--layout", "grid", "self", id,
        ],
        Some(&root),
    );
    assert_eq!(tab["agents"], json!([root, id]));
    let requests =
        host.request(&json!({"op":"desktop","opened":{},"placement_after":0}))["ok"]["placements"]
            .take();
    assert_eq!(requests.as_array().unwrap().len(), 4);
    assert_eq!(requests[0]["data"]["direction"], "right");
    assert_eq!(requests[0]["data"]["caller"], anchor);
    assert_eq!(requests[1]["data"]["direction"], "down");
    assert_eq!(requests[1]["data"]["caller"], anchor);
    assert_eq!(requests[1]["data"]["agents"], json!([id]));
    assert_eq!(requests[2]["data"]["agents"], json!([]));
    assert_eq!(requests[3]["data"]["layout"], "grid");
    assert_eq!(requests[3]["data"]["agents"], json!([root, id]));
}

#[test]
fn pane_requests_follow_spawns_and_survive_until_workspace_save() {
    let mut host = Host::new("placements");
    let root = host.root();
    let spawn = |extra: &str| {
        host.call(
            &["agent", "spawn", "-m", "astra", "-e", "high", extra],
            Some(&root),
        )["id"]
            .clone()
    };
    let a = spawn("--pane");
    let b = spawn("--notify");
    spawn("--notify");
    let args = [
        "ui",
        "tab",
        "--title",
        "Workers",
        a.as_str().unwrap(),
        b.as_str().unwrap(),
        "--key",
        "workers",
    ];
    let tab = host.call(&args, Some(&root));
    assert_eq!(tab["agents"], json!([a, b]));
    assert_eq!(host.call(&args, Some(&root)), tab);
    let pane = host.call(
        &["ui", "open", b.as_str().unwrap(), b.as_str().unwrap()],
        Some(&root),
    );
    assert_eq!(pane["agents"], json!([b]));
    host.crash();
    host.start();
    let poll = |after: i64| {
        host.request(&json!({"op":"desktop","opened":{},"placement_after":after}))["ok"]["placements"].take()
    };
    let all = poll(0);
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(all[0]["data"]["caller"], root);
    assert_eq!(all[0]["data"]["agents"], json!([a]));
    assert_eq!(all[1]["data"]["tab"], "Workers");
    assert_eq!(poll(tab["queued"].as_i64().unwrap()), json!([all[2]]));
    host.request(&json!({"op":"workspace","state":"{}","placement_ack":tab["queued"]}));
    assert_eq!(poll(0), json!([all[2]]));
    assert_eq!(
        host.call(&["agent", "show", a.as_str().unwrap()], None)["parent"],
        root
    );
}

#[test]
fn reimport_restores_omp_images_for_copied_journals() {
    let host = Host::new("omp-image");
    let hash = "a".repeat(64);
    let file = host.dir.join("copy.jsonl");
    let header = json!({"type":"session","id":"copy","cwd":host.dir});
    let image = json!({"type":"image","data":format!("blob:sha256:{hash}"),"mimeType":"image/png"});
    let prompt = json!({"type":"message","id":"m","message":{"role":"user","content":[image]}});
    fs::write(&file, format!("{header}\n{prompt}\n")).unwrap();
    let import = || host.call(&["import", "omp", file.to_str().unwrap()], None);
    assert_eq!(
        import()["omp"]["omissions"][0]["reason"],
        "image blob not found"
    );
    let blobs = host
        .dir
        .canonicalize()
        .unwrap()
        .join(".local/share/omp/blobs");
    fs::create_dir_all(&blobs).unwrap();
    let blob = blobs.join(hash);
    fs::write(&blob, b"image").unwrap();
    assert_eq!(import()["omp"]["omissions"], json!([]));
    let paths = host
        .db()
        .prepare("SELECT json_extract(data,'$.attachments[0].path') FROM events WHERE kind='user'")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(paths, [blob.to_str().unwrap()]);
}

#[test]
fn exact_paseo_history_import_waits_and_links_a_closed_child_without_starting_it() {
    let host = Host::new("exact");
    let agents = host.dir.join("paseo-home/agents");
    fs::create_dir_all(&agents).unwrap();
    let write = |id: &str, parent: &str| {
        let path = host.dir.join(format!("{id}.jsonl"));
        let header = json!({"type":"session","id":id,"cwd":host.dir});
        let prompt = json!({"type":"message","message":{"role":"user","content":"original"}});
        let reply = json!({"type":"message","message":{"role":"assistant","content":"finished"}});
        fs::write(&path, format!("{header}\n{prompt}\n{reply}\n")).unwrap();
        let meta = json!({"id":id,"provider":"omp","lastStatus":"closed","title":id,
            "labels":{"paseo.parent-agent-id":parent},"persistence":{"sessionId":id,"nativeHandle":path}});
        fs::write(agents.join(format!("{id}.json")), meta.to_string()).unwrap();
    };
    write("parent", "");
    write("child", "parent");
    let args = ["import", "paseo", "--agent", "child"];
    let lock = fs::File::create(host.dir.join("import.lock")).unwrap();
    lock.lock().unwrap();
    let mut import = host
        .cmd()
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut waiting = String::new();
    BufReader::new(import.stderr.take().unwrap())
        .read_line(&mut waiting)
        .unwrap();
    assert!(waiting.contains("Waiting"));
    assert!(
        host.call(&["agent", "list", "--all"], None)
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(lock);
    let result = import.wait_with_output().unwrap();
    assert!(result.status.success());
    let child: Value = serde_json::from_slice(&result.stdout).unwrap();
    let id = child["id"].as_str().unwrap();
    assert_eq!(child["imported"], true);
    assert_eq!(
        host.call(&["agent", "list", "--all"], None)
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(host.call(&args, None), json!({"id":id,"imported":false}));
    let parent = host.call(&["import", "paseo", "--agent", "parent"], None);
    let info = host.call(&["agent", "show", id], None);
    assert_eq!(info["parent"], parent["id"]);
    assert_eq!(info["state"], "idle");
    let log = host.call(&["agent", "logs", id], None);
    assert_eq!(log.as_array().unwrap().len(), 2);
    assert_eq!(log[0]["body"], "original");
    assert_eq!(log[1]["body"], "finished");
    let db = host.db();
    assert!(
        !db.prepare("SELECT 1 FROM inbox UNION ALL SELECT 1 FROM import_moves")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn live_paseo_handoff_is_per_session_and_replay_safe() {
    let mut host = Host::new("handoff");
    let paseo = host.dir.join("paseo");
    fs::write(
        &paseo,
        r#"#!/bin/sh
set -eu
echo "$2" >> "$PLY_HOME/notices"
exit 1
"#,
    )
    .unwrap();
    fs::set_permissions(&paseo, fs::Permissions::from_mode(0o700)).unwrap();
    let first = host.root();
    let second = host.root();
    let history = host.root();
    let db = host.db();
    let message = "Moved to Ply, continue.";
    let key = "move:paseo:old-id:one";
    let other = "move:two";
    db.execute(
        "INSERT INTO import_moves(agent,key) VALUES(?,?),(?,?)",
        (&first, key, &second, other),
    )
    .unwrap();
    db.execute(
        "INSERT INTO import_refs VALUES('paseo:history',?)",
        [&history],
    )
    .unwrap();
    let ack = json!({"op":"import","action":"ack","ids":[key,other]});
    assert_eq!(
        host.request(&ack)["ok"]["moved"].as_array().unwrap().len(),
        2
    );
    let send = json!({"op":"send","key":key,"args":[first,"--",message]});
    let accepted = host.request(&send);
    assert_eq!(accepted["ok"]["accepted"], true);
    host.call(&["agent", "wait", &first], None);
    host.crash();
    host.start();
    assert_eq!(host.request(&send), accepted);
    let pending = host.request(&ack);
    assert_eq!(pending["ok"]["moved"].as_array().unwrap().len(), 1);
    assert_eq!(pending["ok"]["moved"][0]["agent"], second);
    assert_eq!(pending["ok"]["moved"][0]["cwd"], json!(host.dir));
    let messages = |id: &str| {
        db.prepare("SELECT body FROM events WHERE agent=? AND kind='user'")
            .unwrap()
            .query_map([id], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let sent = messages(&first);
    assert_eq!(sent, [message]);
    assert!(messages(&second).is_empty() && messages(&history).is_empty());
    host.request(&json!({"op":"send","key":other,"args":[second,"--",message]}));
    assert_eq!(messages(&second), [message]);
    assert_eq!(host.request(&ack)["ok"]["moved"], json!([]));
    host.request(&json!({"op":"send","key":"move:paseo:fake:x","args":[history,"--",message]}));
    for id in [&first, &second, &history] {
        host.call(&["agent", "wait", id], None);
    }
    assert_eq!(messages(&history), [message]);
    assert!(!host.dir.join("notices").exists());
}

#[test]
fn desktop_opens_and_forks_in_the_session_project() {
    let host = Host::new("project");
    let project = host.dir.join("separate project");
    fs::create_dir(&project).unwrap();
    let session = host.request(&json!({"op":"spawn","key":"project-agent","cwd":project,"args":["--title","Test project"]}));
    let id = session["ok"]["id"].as_str().unwrap();
    let sessions = host.request(&json!({"op":"sessions","query":"Test project"}));
    assert_eq!(sessions["ok"]["rows"][0]["cwd"], json!(project));
    let fork = host.request(&json!({"op":"fork","key":"project-fork","args":[id]}));
    assert_eq!(fork["ok"]["cwd"], json!(project));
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
        host.call(&["agent", "search", "zebra"], None)
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        host.call(&["agent", "search", "ze"], None)
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(host.call(&["agent", "search", "payload"], None), json!([]));
    assert_eq!(
        host.call(&["agent", "show", "search index"], None)["id"],
        root
    );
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
        host.call(&["agent", "search", "hello once"], None)
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn idle_background_owner_receives_reports_without_a_pane() {
    let h = Host::new("idle-owner");
    let curl = h.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
case "$*" in */v1/pi/stream*) ;; *) exit 1 ;; esac
cat > "$PLY_HOME/request"
echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let owner = h.root();
    let other = h.root();
    let spawn = |parent: &str| {
        h.call(
            &["agent", "spawn", "--notify", "-m", "astra", "-e", "high"],
            Some(parent),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let child = spawn(&owner);
    let worker = spawn(&other);
    let watched = spawn(&other);
    assert_eq!(
        h.request(&json!({"op":"agent-panes","opened":[other]}))["ok"],
        true
    );
    let dormant = |key| {
        let rejected =
            h.request(&json!({"op":"send","args":[owner,"unrelated"],"caller":worker,"key":key}));
        assert!(
            rejected["error"].as_str().unwrap().contains("dormant"),
            "{rejected}"
        );
    };
    let report = |text| {
        h.call(&["agent", "send", &owner, text], Some(&worker));
        assert_eq!(h.call(&["agent", "wait", &owner], None)["state"], "idle");
        assert!(
            fs::read_to_string(h.dir.join("request"))
                .unwrap()
                .contains(text)
        );
    };
    dormant("unrelated");
    let timer = h.call(
        &[
            "schedule", "add", "--every", "1h", "--agent", &owner, "check",
        ],
        None,
    );
    report("targeted timer");
    h.call(&["schedule", "pause", timer["id"].as_str().unwrap()], None);
    dormant("paused");
    let owned = h.call(
        &[
            "schedule", "add", "--every", "1h", "-m", "astra", "-e", "high", "check",
        ],
        Some(&owner),
    );
    report("owned timer");
    h.call(
        &["schedule", "remove", owned["id"].as_str().unwrap()],
        Some(&owner),
    );
    dormant("removed");
    let job = h.call(&["job", "run", "--no-wake", "sleep 60"], Some(&owner));
    report("live job");
    h.call(&["job", "stop", job["id"].as_str().unwrap()], Some(&owner));
    dormant("finished");
    h.call(
        &["agent", "send", &worker, "Report back to me"],
        Some(&owner),
    );
    h.call(&["agent", "wait", &worker], None);
    h.call(&["agent", "wait", &other], None);
    h.call(&["agent", "watch", &watched], Some(&owner));
    for (sender, report) in [
        (&child, "child result"),
        (&worker, "handover result"),
        (&watched, "watched result"),
    ] {
        assert_eq!(h.call(&["agent", "show", &owner], None)["state"], "idle");
        h.call(&["agent", "send", &owner, report], Some(sender));
        assert_eq!(h.call(&["agent", "wait", &owner], None)["state"], "idle");
        assert!(
            fs::read_to_string(h.dir.join("request"))
                .unwrap()
                .contains(report)
        );
    }
    assert!(
        !h.db()
            .prepare("SELECT 1 FROM placements")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn peer_send_cannot_reactivate_dormant_history() {
    let h = Host::new("peer-history");
    let peer = h.root();
    let history = h.root();
    let native = h.root();
    let child = h.call(
        &["agent", "spawn", "-m", "astra", "-e", "high"],
        Some(&peer),
    );
    let db = h.db();
    db.execute(
        "UPDATE agents SET source='omp',external_id='archive' WHERE id=?",
        [&history],
    )
    .unwrap();
    assert_eq!(
        h.request(&json!({"op":"agent-panes","opened":[peer]}))["ok"],
        true
    );
    // Keep accepted controls queued without contacting a provider.
    h.request(&json!({"op":"prepare-update"}));
    let send = |id: &str, mode: &str| {
        let mut args = vec![id];
        if !mode.is_empty() {
            args.push(mode);
        }
        args.extend(["--", "overlap?"]);
        json!({"op":"send","caller":peer,"key":format!("{id}:{mode}"),"args":args})
    };
    for id in [&history, &native] {
        for mode in ["", "--queue", "--interrupt", "--steer"] {
            let response = h.request(&send(id, mode));
            assert!(
                response["error"]
                    .as_str()
                    .is_some_and(|e| e.contains("dormant")),
                "{response}"
            );
        }
    }
    for table in ["inbox", "placements", "events WHERE kind='user'"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    let scheduled = h.root();
    h.call(
        &[
            "schedule",
            "add",
            "--at",
            "1",
            "--agent",
            &scheduled,
            "scheduled work",
        ],
        None,
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while !db
        .prepare("SELECT 1 FROM inbox WHERE agent=? AND state='pending'")
        .unwrap()
        .exists([&scheduled])
        .unwrap()
    {
        assert!(Instant::now() < deadline, "scheduled delivery missing");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        h.request(&send(child["id"].as_str().unwrap(), "--queue"))["ok"]["accepted"],
        true
    );
    assert_eq!(
        h.request(&json!({"op":"send","key":"user","args":[native,"resume"]}))["ok"]["accepted"],
        true
    );
    assert_eq!(
        h.request(&json!({"op":"agent-panes","opened":[peer,history]}))["ok"],
        true
    );
    assert_eq!(
        h.request(&send(&history, "--queue"))["ok"]["accepted"],
        true
    );
}

#[test]
fn only_a_new_user_send_resumes_a_killed_session() {
    let h = Host::new("resume-on-send");
    let root = h.call(&["agent", "spawn", "--pane"], None)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = h.root();
    let child = h.call(
        &["agent", "spawn", "-m", "astra", "-e", "high"],
        Some(&root),
    );
    let child = child["id"].as_str().unwrap();
    // Leave the requested pane unacknowledged so accepted messages stay pending.
    assert_eq!(
        h.request(&json!({"op":"agent-panes","opened":[]}))["ok"],
        true
    );
    h.call(&["agent", "send", &root, "old task"], None);
    h.call(&["agent", "kill", &root], None);
    let state = || h.call(&["agent", "show", &root], None)["state"].take();
    let send = json!({"op":"send","key":"new","args":[root,"--steer","--","new task"]});
    let mut from_agent = send.clone();
    from_agent["caller"] = json!(other);
    assert!(h.request(&from_agent)["error"].is_string());
    assert!(h.request(&json!({"op":"send","key":"empty","args":[root," "]}))["error"].is_string());
    assert_eq!(state(), "killed");

    let receipt = h.request(&send);
    assert_eq!(receipt["ok"]["accepted"], true);
    assert_eq!(state(), "idle");
    assert_eq!(h.call(&["agent", "show", child], None)["state"], "killed");
    let log = h.call(&["agent", "logs", &root], None);
    assert_eq!(log[0]["delivery"], "cancelled");
    assert_eq!(log[1]["kind"], "killed");
    assert_eq!(log[2]["delivery"], "pending");
    assert_eq!(log[2]["body"], "new task");

    // A lost receipt retried after another kill must not undo that kill.
    h.call(&["agent", "kill", &root], None);
    assert_eq!(h.request(&send), receipt);
    assert_eq!(state(), "killed");
    assert_eq!(
        h.call(&["agent", "logs", &root], None)
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn nested_ownership_and_detached_terminal() {
    let mut h = Host::new("owner");
    let root = h.root();
    assert!(
        !h.cmd()
            .env("PLY_AGENT", &root)
            .args(["agent", "spawn", "-m", "sol"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let spawn = [
        "agent", "spawn", "-m", "astra", "-e", "medium", "--title", "WORKER",
    ];
    let child = h.call(&spawn, Some(&root));
    let id = child["id"].as_str().unwrap();
    let grand = h.call(&spawn, Some(id));
    let leaf = grand["id"].as_str().unwrap();
    h.call(&["agent", "title", "NEW TOPIC"], Some(id));
    assert_eq!(
        h.call(&["agent", "list"], Some(&root))[0]["title"],
        "NEW TOPIC"
    );
    assert_eq!(
        h.call(&["agent", "tree", &root], None)
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        h.call(&["agent", "list", "--by", id], Some(&root))[0]["id"],
        leaf
    );
    assert_eq!(
        h.call(&["agent", "list", "--all"], Some(id))
            .as_array()
            .unwrap()
            .len(),
        3
    );
    h.call(
        &[
            "schedule",
            "add",
            "--every",
            "1h",
            "--agent",
            id,
            "next task",
        ],
        Some(id),
    );
    h.call(
        &[
            "schedule",
            "add",
            "--cron",
            "*/5 * * * *",
            "--agent",
            leaf,
            "other task",
        ],
        Some(leaf),
    );
    h.call(&["agent", "promote", leaf], None);
    let active = h.call(&["job", "run", "sleep 60"], Some(id));
    let detached = h.call(&["job", "pty", "--no-wake", "cat"], Some(id));
    let pty = detached["id"].as_str().unwrap();
    h.crash();
    h.start();
    h.call(&["job", "resize", pty, "80", "25"], None);
    h.call(&["job", "input", pty, "survived\n"], None);
    h.call(&["agent", "kill", &root], None);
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
    assert_eq!(h.call(&["job", "status", pty], None)["state"], "stopped");
    assert_eq!(
        h.call(&["schedule", "list", "--by", id], None)[0]["enabled"],
        false
    );
    assert_eq!(
        h.call(&["schedule", "list", "--by", leaf], None)[0]["enabled"],
        true
    );
    assert_eq!(h.call(&["agent", "show", leaf], None)["state"], "idle");
    assert_eq!(h.call(&["agent", "show", id], None)["state"], "killed");
}

#[test]
fn writer_contention_preserves_the_turn_and_keeps_reads_live() {
    let host = Host::new("writer");
    let curl = host.dir.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
case "$*" in */v1/pi/stream*) ;; *) exit 1 ;; esac
cat >/dev/null
echo request >> "$PLY_HOME/requests"
while [ ! -f "$PLY_HOME/release" ]; do sleep 0.01; done
touch "$PLY_HOME/sent"
printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\nok\n</reply>\n<stop/>"}],"stopReason":"stop"}}'
"#,
    )
    .unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let agent = host.call(&["agent", "spawn", "-m", "astra", "--", "test"], None);
    let id = agent["id"].as_str().unwrap();
    host.wait_for_file("requests");
    let db = host.db();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    fs::write(host.dir.join("release"), "").unwrap();
    host.wait_for_file("sent");
    let args = ["agent", "send", id, "--key", "during-import", "--", "steer"];
    let mut send = host
        .cmd()
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut job = host
        .cmd()
        .args(["job", "run", "--", "printf once >> effect"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Hold the writer past the old RPC and job deadline.
    std::thread::sleep(Duration::from_secs(11));
    assert_eq!(host.call(&["agent", "show", id], None)["state"], "running");
    assert!(send.try_wait().unwrap().is_none());
    assert!(job.try_wait().unwrap().is_none());
    db.execute_batch("ROLLBACK").unwrap();
    let sent = send.wait_with_output().unwrap();
    assert!(sent.status.success());
    let receipt: Value = serde_json::from_slice(&sent.stdout).unwrap();
    assert_eq!(host.call(&args, None), receipt);
    let launched = job.wait_with_output().unwrap();
    assert!(launched.status.success());
    let handle: Value = serde_json::from_slice(&launched.stdout).unwrap();
    host.call(&["job", "wait", handle["id"].as_str().unwrap()], None);
    assert_eq!(fs::read_to_string(host.dir.join("effect")).unwrap(), "once");
    assert_eq!(host.call(&["agent", "wait", id], None)["state"], "idle");
    assert_eq!(
        fs::read_to_string(host.dir.join("requests")).unwrap(),
        "request\nrequest\n"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE key='during-import' AND body='steer'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let log = host.call(&["agent", "logs", id], None);
    assert!(
        log.as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "assistant" && e["body"] == "ok")
    );
}

#[test]
#[cfg(target_os = "linux")]
fn desktop_bridge_starts_a_stopped_service_only_for_the_default_home() {
    let mut host = Host::new("autostart");
    host.crash();
    let ctl = host.dir.join("systemctl");
    fs::write(
        &ctl,
        "#!/bin/sh\necho \"$*\" >> starts\necho 'not part of the protocol'\n",
    )
    .unwrap();
    fs::set_permissions(ctl, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!host.cmd().arg("bridge").output().unwrap().status.success());
    assert!(!host.dir.join("starts").exists());
    std::os::unix::fs::symlink(".", host.dir.join(".ply")).unwrap();
    let mut bridge = host
        .cmd()
        .env_remove("PLY_HOME")
        .env("HOME", &host.dir)
        .arg("bridge")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(bridge.stdin.take().unwrap(), "{}", json!({"op":"hello"})).unwrap();
    host.wait_for_file("starts");
    host.start();
    let result = bridge.wait_with_output().unwrap();
    assert!(result.status.success());
    let reply: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reply["ok"]["protocol"], 1);
    let starts = fs::read_to_string(host.dir.join("starts")).unwrap();
    assert_eq!(starts.lines().count(), 1);
    assert!(starts.ends_with(" start ply.service\n"));
    assert_eq!(starts.contains("--user"), unsafe { libc::geteuid() } != 0);
}

#[test]
fn bridge_streams_an_original_and_exact_ranges_without_chunk_round_trips() {
    let host = Host::new("media-stream");
    let path = host.dir.join("clip with spaces.mp4");
    let bytes: Vec<u8> = (0..=255).cycle().take(900_000).collect();
    fs::write(&path, &bytes).unwrap();
    let read = |mut request: Value| {
        request["op"] = "media".into();
        request["path"] = json!(path);
        request["stream"] = true.into();
        let mut child = host
            .cmd()
            .arg("bridge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let mut parts = output.stdout.splitn(2, |b| *b == b'\n');
        let header: Value = serde_json::from_slice(parts.next().unwrap()).unwrap();
        let data = parts.next().unwrap();
        if !data.is_empty() {
            assert_eq!(header["ok"]["stream"], data.len());
            assert_eq!(header["ok"]["size"], bytes.len());
        }
        (header, data.to_vec())
    };
    assert_eq!(read(json!({"limit":bytes.len()})).1, bytes);
    assert_eq!(
        read(json!({"limit":bytes.len(),"offset":833333,"length":65000})).1,
        bytes[833333..898333]
    );
    for request in [
        json!({"limit":bytes.len()-1}),
        json!({"limit":bytes.len(),"offset":898000,"length":2001}),
    ] {
        let (header, data) = read(request);
        assert!(header["error"].is_string() && data.is_empty());
    }
    fs::remove_file(&path).unwrap();
    let (header, data) = read(json!({"limit":bytes.len()}));
    assert!(header["error"].is_string() && data.is_empty());
}

#[test]
fn bridge_tunnels_raw_bytes_to_loopback_without_a_daemon() {
    use std::io::Read;
    let mut host = Host::new("tunnel");
    host.crash();
    let open = |port: u16| {
        let mut bridge = host
            .cmd()
            .arg("bridge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = bridge.stdin.take().unwrap();
        // The first bytes can share a packet with the request.
        let mut head = json!({"op":"tunnel","port":port}).to_string().into_bytes();
        head.extend(b"\nGET \0\xff\n");
        input.write_all(&head).unwrap();
        (bridge, input)
    };
    for address in ["127.0.0.1:0", "[::1]:0"] {
        let listener = std::net::TcpListener::bind(address).unwrap();
        let (bridge, mut input) = open(listener.local_addr().unwrap().port());
        let (mut server, _) = listener.accept().unwrap();
        let mut head = [0; 7];
        server.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"GET \0\xff\n");
        input.write_all(b"rest").unwrap();
        let mut rest = [0; 4];
        server.read_exact(&mut rest).unwrap();
        assert_eq!(&rest, b"rest");
        let body = vec![0xfe; 1 << 20];
        let sent = body.clone();
        std::thread::spawn(move || server.write_all(&sent).unwrap());
        let result = bridge.wait_with_output().unwrap();
        assert!(result.status.success());
        assert_eq!(
            result.stdout,
            [b"{\"ok\":true}\n".as_slice(), &body].concat()
        );
        // A closed phone connection must not leave the bridge waiting on the server.
        let (bridge, input) = open(listener.local_addr().unwrap().port());
        let _held = listener.accept().unwrap();
        drop(input);
        assert!(bridge.wait_with_output().unwrap().status.success());
    }
    // sshd must be able to close its pipe while the server is silent.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (mut bridge, _input) = open(silent.local_addr().unwrap().port());
    let mut output = bridge.stdout.take().unwrap();
    output.read_exact(&mut [0; 12]).unwrap();
    let _held = silent.accept().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let (closed, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(output);
        closed.send(()).unwrap();
    });
    let result = wait.recv_timeout(Duration::from_secs(3));
    bridge.kill().unwrap();
    bridge.wait().unwrap();
    result.unwrap();
    let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = unused.local_addr().unwrap().port();
    drop(unused);
    let (bridge, _input) = open(port);
    let result = bridge.wait_with_output().unwrap();
    let reply: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(reply["error"].as_str().unwrap().contains(&port.to_string()));
}

#[test]
fn bridge_pages_history_when_the_running_daemon_predates_transcript() {
    let mut host = Host::new("legacy");
    let id = host.root();
    host.db()
        .execute(
            "INSERT INTO events(agent,kind,body,time) VALUES(?,'assistant','older reply',1)",
            [&id],
        )
        .unwrap();
    host.crash();
    let socket = host.dir.join("server.sock");
    fs::remove_file(&socket).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
    let mut bridge = host
        .cmd()
        .arg("bridge")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = bridge.stdin.take().unwrap();
    let q = json!({"op":"transcript","agent":id});
    writeln!(input, "{q}\n{q}").unwrap();
    drop(input);
    let (mut client, _) = listener.accept().unwrap();
    let mut requests = BufReader::new(client.try_clone().unwrap()).lines();
    for error in ["unknown operation: transcript", "read failed"] {
        assert_eq!(requests.next().unwrap().unwrap(), q.to_string());
        writeln!(client, "{}", json!({"error":error})).unwrap();
    }
    let result = bridge.wait_with_output().unwrap();
    assert!(result.status.success());
    let replies: Vec<Value> = serde_json::Deserializer::from_slice(&result.stdout)
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(replies[0]["ok"]["events"][0]["body"], "older reply");
    assert_eq!(replies[1]["error"], "read failed");
}

#[test]
fn long_session_opens_at_tail_and_finds_distant_tool_results() {
    let h = Host::new("scroll");
    let agent = h.root();
    let mut db = h.db();
    let tx = db.transaction().unwrap();
    let add = |kind: &str, body: &str, data: Value| {
        tx.execute(
            "INSERT INTO events(agent,kind,body,time,data) VALUES(?,?,?,1,?)",
            (&agent, kind, body, data.to_string()),
        )
        .unwrap();
        tx.last_insert_rowid()
    };
    let prompt = add("user", "Original question", json!({}));
    let shell = add("shell", "inspect", json!({"id":"batch","index":0}));
    add("shell", "other", json!({"id":"batch","index":1}));
    for n in 0..350 {
        add("delta", "intermediate", json!({}));
        add("assistant", &format!("Answer {n}"), json!({}));
    }
    add("output", "not mine", json!({"id":"batch","index":1}));
    add(
        "output",
        "zebra checkpoint",
        json!({"id":"batch","index":0}),
    );
    let head = add(
        "shell_end",
        "",
        json!({"id":"batch","index":0,"elapsed_ms":420}),
    );
    tx.commit().unwrap();
    let mut snapshot =
        h.request(&json!({"op":"desktop","opened":{(agent.as_str()):0},"windowed":true}));
    let mut page = snapshot["ok"]["events"][&agent].take();
    assert_eq!(snapshot["ok"]["head"][&agent], head);
    assert_eq!(snapshot["ok"]["older"][&agent], true);
    assert_eq!(
        page.as_array().unwrap().last().unwrap()["body"],
        "Answer 349"
    );
    let request = |mut q: Value| {
        q["op"] = "transcript".into();
        q["agent"] = agent.as_str().into();
        let mut reply = h.request(&q);
        assert!(reply["error"].is_null(), "{reply}");
        reply["ok"].take()
    };
    let mut answers = Vec::new();
    loop {
        answers.extend(
            page.as_array()
                .unwrap()
                .iter()
                .rev()
                .filter(|e| e["kind"] == "assistant")
                .map(|e| e["body"].as_str().unwrap().to_owned()),
        );
        if page[0]["seq"] == prompt {
            break;
        }
        let first = page[0]["seq"].as_i64().unwrap();
        page = request(json!({"before":first}))["events"].take();
        assert!(page[0]["seq"].as_i64().unwrap() < first);
    }
    assert_eq!(
        answers,
        (0..350)
            .rev()
            .map(|n| format!("Answer {n}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        request(json!({"after":prompt}))["events"][0]["tool_ms"],
        420
    );
    assert_eq!(
        request(json!({"prompt":true,"before":head}))["prompt"],
        prompt
    );
    assert_eq!(
        request(json!({"query":"Zebra","tools":true}))["hits"][0]["seq"],
        shell
    );
    let result = request(json!({"tool":shell}));
    assert_eq!(result["events"][0]["body"], "zebra checkpoint");
    assert_eq!(result["events"][1]["kind"], "shell_end");
    db.execute(
        "INSERT INTO events(agent,kind,body,time) VALUES(?,'user','Follow up',2)",
        [&agent],
    )
    .unwrap();
    let new = db.last_insert_rowid();
    let live = h.request(&json!({"op":"desktop","opened":{(agent.as_str()):head},"windowed":true}));
    assert_eq!(live["ok"]["events"][&agent][0]["seq"], new);
}

#[test]
fn large_shell_streams_keep_exact_files_and_bounded_previews() {
    let host = Host::new("long-output");
    let id = host.root();
    let text = "a".to_owned() + &"水".repeat(156000) + "final diagnostic";
    fs::write(host.dir.join("input"), &text).unwrap();
    let batch = json!({"commands":[{"command":"cat input; cat input >&2; exit 7"}]});
    let result = host.call(&["shell", &batch.to_string()], Some(&id));
    let row = &result["results"][0];
    assert_eq!(row["exit"], 7);
    for stream in ["stdout", "stderr"] {
        let shown = row[stream].as_str().unwrap();
        let (prefix, note) = shown.split_once("\n[… ").unwrap();
        let (note, tail) = note.split_once("]\n").unwrap();
        let (count, path) = note.split_once(" more chars in ").unwrap();
        assert_eq!(prefix.chars().count(), 5000);
        assert_eq!(tail.chars().count(), 5000);
        assert!(text.starts_with(prefix) && text.ends_with(tail));
        assert_eq!(
            count.parse::<usize>().unwrap(),
            text.chars().count() - 10_000
        );
        assert_eq!(fs::read_to_string(path).unwrap(), text);
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
        let rendered:String=host.db().query_row("SELECT group_concat(body,'' ORDER BY seq) FROM events WHERE kind='output' AND json_extract(data,'$.stream')=?",[stream],|r|r.get(0)).unwrap();
        assert_eq!(rendered, shown);
    }
    assert_ne!(row["stdout"], row["stderr"]);
    let batch = json!({"parallel":true,"commands":[
        {"command":"printf 'a水🌊z'","limit":3},
        {"command":"cat input","limit":0},
        {"command":"printf 'a水🌊z'","limit":4},
        {"command":"cat input","limit":null}
    ]});
    let result = host.call(&["shell", &batch.to_string()], Some(&id));
    let rows = &result["results"];
    let path = rows[0]["stdout"]
        .as_str()
        .unwrap()
        .strip_prefix("a水\n[… 1 more chars in ")
        .unwrap()
        .strip_suffix("]\nz")
        .unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "a水🌊z");
    assert_eq!(rows[1]["stdout"], text);
    assert_eq!(rows[2]["stdout"], "a水🌊z");
    assert_eq!(
        rows[3]["stdout"]
            .as_str()
            .unwrap()
            .split_once("\n[… ")
            .unwrap()
            .0
            .chars()
            .count(),
        5000
    );
}

#[test]
fn inspect_and_replayed_images_use_the_bytes_not_the_filename() {
    let host = Host::new("image-types");
    let path = host.dir.join("photo.png");
    fs::write(&path, b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xc0\x00\x0b\x08\x00\x01\x00\x01\x01\x01\x11\x00\xff\xd9").unwrap();
    let out = host.dir.join("inspect.json");
    fs::write(&out, "").unwrap();
    let inspect = || {
        host.cmd()
            .args(["file", "inspect"])
            .arg(&path)
            .env("PLY_INSPECT_FILE", &out)
            .output()
            .unwrap()
    };
    assert!(inspect().status.success());
    let item: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(item["inspect"]["mime"], "image/jpeg");
    fs::write(&path, b"not an image").unwrap();
    assert!(!inspect().status.success());
    let agent = host.root();
    let mut legacy = item["inspect"].clone();
    legacy["mime"] = "image/png".into();
    let db = host.db();
    db.execute(
        "INSERT INTO events(agent,kind,body,time,data) VALUES(?,'assistant','',1,?)",
        (
            &agent,
            json!({"calls":[{"id":"one","name":"shell","arguments":{}}]}).to_string(),
        ),
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(agent,kind,body,time,data) VALUES(?,'tool','pixels',2,?)",
        (&agent, json!({"id":"one","media":[legacy]}).to_string()),
    )
    .unwrap();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
cat > "$PLY_HOME/request"
printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<stop/>"}]}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "Resume"], None);
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let request: Value =
        serde_json::from_slice(&fs::read(host.dir.join("request")).unwrap()).unwrap();
    let image = request["context"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["content"].as_array().unwrap())
        .find(|b| b["type"] == "image")
        .unwrap();
    assert_eq!(image["mimeType"], "image/jpeg");
}

#[test]
fn independent_shell_results_and_pipeline_failure() {
    let h = Host::new("batch");
    let id = h.root();
    let call = |parallel| {
        h.call(&["shell",&json!({"parallel":parallel,"commands":[{"command":"false | cat"},{"command":"printf separate; touch second"}]}).to_string()],Some(&id))
    };
    let sequential = call(false);
    assert_eq!(sequential["isError"], true);
    assert_eq!(sequential["results"][1]["status"], "skipped");
    assert_eq!(
        sequential["results"][1]["reason"],
        "Sequential batch stopped: command at index 0 exited with code 1."
    );
    assert!(!h.dir.join("second").exists());
    let result = call(true);
    assert_eq!(result["isError"], true);
    assert!(h.dir.join("second").exists());
    assert!(result.to_string().contains("separate"));
    let broken = h.call(
        &[
            "shell",
            &json!({"parallel":false,"commands":[
                {"command":"yes | head -n 1"}, {"command":"touch lost"}
            ]})
            .to_string(),
        ],
        Some(&id),
    );
    assert_eq!(broken["results"][0]["exit"], 141);
    assert!(
        broken["results"][0]["hint"]
            .as_str()
            .unwrap()
            .contains("SIGPIPE")
    );
    assert_eq!(broken["results"][1]["status"], "skipped");
    assert!(!h.dir.join("lost").exists());
}

#[test]
fn auto_effort_persists_but_the_gateway_gets_a_concrete_level_per_turn() {
    let host = Host::new("auto-effort");
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
case "$*" in
  */v1/systemone*)
    cat >> "$PLY_HOME/judgments"
    echo >> "$PLY_HOME/judgments"
    cat "$PLY_HOME/answer" ;;
  */v1/pi/stream*)
    cat >> "$PLY_HOME/requests"
    echo >> "$PLY_HOME/requests"
    while [ ! -f "$PLY_HOME/release" ]; do sleep 0.01; done
    printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\nok\n</reply>\n<stop/>"}],"stopReason":"stop"}}' ;;
  *) exit 1 ;;
esac
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.db()
        .execute(
            "INSERT OR REPLACE INTO settings VALUES ('thinking',?)",
            [json!({"openai-codex/gpt-6.3-astra":["low","high","max"]}).to_string()],
        )
        .unwrap();
    let id = host.call(&["agent", "spawn", "-m", "astra", "-e", "auto"], None)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = || {
        let snapshot = host.request(&json!({"op":"desktop","opened":{(id.as_str()):0}}));
        snapshot["ok"]["sessions"][0].clone()
    };
    assert!(session()["resolved_effort"].is_null());
    for (prompt, choice) in [("rename", "low"), ("investigate", "max")] {
        fs::write(
            host.dir.join("answer"),
            json!({"usage":{"input_tokens":500,"output_tokens":20},"answers":{"effort":{"type":"choice","choice":choice}}}).to_string(),
        )
        .unwrap();
        host.call(&["agent", "send", &id, prompt], None);
        if prompt == "rename" {
            host.wait_for_file("requests");
            let live = session();
            assert_eq!(live["state"], "running");
            assert_eq!(live["effort"], "auto");
            assert_eq!(live["resolved_effort"], "low");
            fs::write(host.dir.join("release"), "").unwrap();
        }
        host.call(&["agent", "wait", &id], None);
    }
    assert_eq!(host.call(&["agent", "show", &id], None)["effort"], "auto");
    assert_eq!(session()["resolved_effort"], "high");
    host.call(
        &["agent", "model", &id, "-m", "astra", "-e", "medium"],
        None,
    );
    assert!(session()["resolved_effort"].is_null());
    host.call(&["agent", "send", &id, "manual"], None);
    host.call(&["agent", "wait", &id], None);
    let read = |file: &str| {
        fs::read_to_string(host.dir.join(file))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let judgments = read("judgments");
    assert_eq!(judgments.len(), 2);
    // Even the rejected choice was a paid call; manual effort did not call Jev.
    let costs = host.call(&["costs"], None);
    let group = &costs["24h"]["groups"][0];
    assert_eq!(group["purpose"], "auto_effort");
    assert_eq!(group["calls"], 2);
    assert_eq!(group["input"], 1000);
    assert_eq!(group["output"], 40);
    assert!((costs["24h"]["jev_priced_usd"].as_f64().unwrap() - 0.000042).abs() < 1e-12);
    assert_eq!(
        host.call(&["agent", "states", &id], None)[0]["reason"],
        "idle"
    );
    host.request(&json!({"op":"jev-status","enabled":true}));
    // Only the first status lookup hits the gateway, and this response lacks usage.
    fs::write(
        host.dir.join("answer"),
        r#"{"answers":{"state":{"type":"choice","choice":"done"}}}"#,
    )
    .unwrap();
    for _ in 0..2 {
        assert_eq!(
            host.call(&["agent", "states", &id], None)[0]["reason"],
            "jev"
        );
    }
    let quota = host.call(&["quota"], None);
    let week = &quota["costs"]["7d"];
    assert_eq!(week["jev_unpriced_calls"], 1);
    assert_eq!(week["groups"][1]["purpose"], "status");
    assert_eq!(week["groups"][1]["calls"], 1);
    assert_eq!(week["jev_priced_usd"], costs["24h"]["jev_priced_usd"]);
    assert_eq!(judgments[1]["state"], json!({"request":"investigate"}));
    let criteria = judgments[0]["questions"]["effort"]["criteria"]
        .as_object()
        .unwrap();
    assert_eq!(criteria.keys().collect::<Vec<_>>(), ["high", "low"]);
    let requests = read("requests");
    assert_eq!(
        requests
            .iter()
            .map(|r| &r["options"]["reasoning"])
            .collect::<Vec<_>>(),
        ["low", "high", "medium"]
    );
}

#[test]
fn running_chat_uses_new_effort_on_next_request_without_switching_models() {
    let host = Host::new("effort");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
if [ ! -f first ]; then
    cat > request
    mv request first
    while [ ! -f release ]; do sleep 0.01; done
    echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"true","timeout":1}]}}]}}'
else
    cat > second
    printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\ndone\n</reply>\n<stop/>"}]}}'
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "go"], None);
    let end = Instant::now() + Duration::from_secs(8);
    while !host.dir.join("first").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let change = |model| host.request(&json!({"op":"model","args":[agent,"-m",model,"-e","low"]}));
    let pending = change("opus");
    assert_eq!(pending["ok"]["handoff"], "opus");
    let accepted = change("astra");
    fs::write(host.dir.join("release"), "").unwrap();
    host.call(&["agent", "wait", &agent], None);
    assert!(accepted["ok"]["handoff"].is_null());
    assert_eq!(accepted["ok"]["effort"], "low");
    let read = |file: &str| {
        serde_json::from_slice::<Value>(&fs::read(host.dir.join(file)).unwrap()).unwrap()
    };
    let first = read("first");
    let second = read("second");
    assert_eq!(first["options"]["reasoning"], "high");
    assert_eq!(second["options"]["reasoning"], "low");
    assert_eq!(first["modelId"], second["modelId"]);
    assert_eq!(second["context"]["messages"][2]["role"], "toolResult");
}

#[test]
fn agent_cwd_persists_across_shells_and_is_local_to_one_agent() {
    let h = Host::new("cwd");
    let id = h.root();
    let other = h.root();
    let dir = h.dir.join("new dir");
    fs::create_dir(&dir).unwrap();
    let batch = json!({"commands":[{"command":"ply agent cwd 'new dir'"},{"command":"pwd"}]});
    let result = h.call(&["shell", &batch.to_string()], Some(&id));
    assert_eq!(
        result["results"][1]["stdout"],
        format!("{}\n", dir.display())
    );
    assert_eq!(
        h.call(&["agent", "cwd"], Some(&id))
            .as_str()
            .unwrap()
            .trim(),
        dir.to_str().unwrap()
    );
    assert_eq!(
        h.call(&["agent", "show", &other], None)["cwd"],
        json!(h.dir)
    );
    let invalid = h.request(&json!({"op":"cwd","caller":id,"args":[h.dir.join("sessions.db")]}));
    assert!(invalid["error"].is_string());
    assert_eq!(h.call(&["agent", "show", &id], None)["cwd"], json!(dir));
}

#[test]
fn analytics_distinguishes_measured_windows_from_billed_input() {
    let host = Host::new("context-shares");
    let agent = host.root();
    let db = host.db();
    let event = |kind, body, data: Value| {
        db.execute(
            "INSERT INTO events(agent,kind,body,time,data) VALUES(?,?,?,1,?)",
            (&agent, kind, body, data.to_string()),
        )
        .unwrap();
    };
    event(
        "assistant",
        "",
        json!({"model":"astra","usage":{"input":250}}),
    );
    event("user", "Remember this", json!({}));
    event(
        "assistant",
        "Noted",
        json!({"model":"astra","usage":{"input":1200,"contextTokens":900}}),
    );
    event("tool", "Diagnostic log", json!({}));
    event(
        "assistant",
        "Done",
        json!({"model":"astra","usage":{"input":3000}}),
    );
    event(
        "assistant",
        "Done",
        json!({"model":"neon","usage":{"agy_turn_ms":7030,"input":2800000,"context_used":81868}}),
    );
    let report = host.call(&["agent", "analytics", &agent], None);
    let points = report["points"].as_array().unwrap();
    assert_eq!(points.len(), 4);
    assert_eq!(points[0]["context"]["total_only"], 250);
    for (point, total) in points.iter().zip([250, 900, 3000, 81868]) {
        let c = &point["context"];
        assert_eq!(
            c.as_object()
                .unwrap()
                .values()
                .map(|n| n.as_u64().unwrap())
                .sum::<u64>(),
            total
        );
    }
    assert_eq!(points[2]["context"]["total_only"], 0);
    assert_eq!(
        points[2]["context"]["system"],
        points[1]["context"]["system"]
    );
    assert!(points[2]["context"]["outputs"].as_u64().unwrap() > 0);
    assert_eq!(points[3]["input"], 2800000);
}

#[test]
fn analytics_distinguishes_cleanup_from_resets_and_neon_turns() {
    let host = Host::new("context-reset");
    let agent = host.root();
    let db = host.db();
    let event = |kind: &str, body: &str, data: Value| {
        db.execute(
            "INSERT INTO events(agent,kind,body,time,data) VALUES(?,?,?,(SELECT coalesce(max(seq),0)+1 FROM events),?)",
            (&agent, kind, body, data.to_string()),
        ).unwrap();
        db.last_insert_rowid()
    };
    let usage = |used, input| json!({"model":"neon","context_used":used,"input":input,"cached":0,"output":40,"agy_turn_ms":7000,"request_usd":0.41});
    event("session", "original", json!({"profile":"agy"}));
    event("user", "keep the release name", json!({}));
    let old = event(
        "assistant",
        "build status",
        json!({"model":"neon","usage":usage(311603,1243455)}),
    );
    event("end", "", json!({"state":"idle"}));
    event("usage", "", usage(135187, 134482));
    event("user", "review", json!({}));
    event(
        "assistant",
        "result",
        json!({"model":"neon","usage":usage(316081,946268)}),
    );
    event("end", "", json!({"state":"idle"}));
    let mut private = usage(132000, 130000);
    private["handoff"] = (-old).into();
    event("usage", "", private.clone());
    event(
        "assistant",
        "",
        json!({"handoff":-old,"model":"neon","usage":private,"session":"private"}),
    );
    event("context", "", json!({"op":"drop","ids":[old]}));
    event("user", "resume", json!({}));
    event(
        "assistant",
        "next",
        json!({"model":"neon","usage":usage(210000,620000)}),
    );
    event("session", "resumed", json!({"profile":"agy"}));
    event(
        "assistant",
        "done",
        json!({"model":"neon","usage":usage(153082,1021672)}),
    );
    let report = host.call(&["agent", "analytics", &agent], None);
    let points = report["points"].as_array().unwrap();
    assert_eq!(points.len(), 6);
    assert_eq!(points[0]["input"], 1243455);
    assert_eq!(points[0]["aggregate"], true);
    for i in [1, 3] {
        assert_eq!(points[i]["kind"], "idle");
        assert!(points[i]["context"].is_null());
        assert_eq!(points[i]["usd"], 0.41);
    }
    assert_eq!(report["compactions"].as_array().unwrap().len(), 1);
    let edit = &report["compactions"][0];
    assert_eq!(edit["before"], 316081);
    assert_eq!(edit["after"], 210000);
    assert_eq!(report["resets"].as_array().unwrap().len(), 1);
    assert_eq!(report["resets"][0]["after_point"], 5);
}

#[test]
fn context_inspection_distinguishes_inputs_and_finds_active_tool_output() {
    let host = Host::new("context-inspect");
    let agent = host.root();
    let db = host.db();
    let event = |kind: &str, body: &str, data: Value| {
        db.execute(
            "INSERT INTO events(agent,kind,body,time,data) VALUES(?,?,?,1,?)",
            (&agent, kind, body, data.to_string()),
        )
        .unwrap();
        db.last_insert_rowid()
    };
    let human = event("user", "Approved after slides", json!({}));
    event("user", "check", json!({"sender":"schedule:1"}));
    event("user", "finished", json!({"sender":"job:2"}));
    event("user", "review", json!({"sender":"peer"}));
    let call = event(
        "assistant",
        "",
        json!({"calls":[{"id":"test","name":"shell","arguments":{"commands":[{"command":"cargo test"}]}}]}),
    );
    let result = event("tool",&json!({"meter":{"input":5678},"results":[{"exit":1,"stderr":"expected 12, got 17","stdout":""}]}).to_string(),json!({"id":"test","group":call,"preview":true}));
    event("tool_result", "ok", json!({}));
    let list = host.call(&["context", "list"], Some(&agent));
    assert_eq!(
        list.as_array()
            .unwrap()
            .iter()
            .map(|e| e["origin"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "human",
            "schedule",
            "job",
            "agent",
            "assistant",
            "tool",
            "tool"
        ]
    );
    assert_eq!(list[4]["preview"], "cargo test");
    let largest = || {
        host.call(
            &["context", "list", "--origin", "tool", "--largest", "1"],
            Some(&agent),
        )
    };
    let row = &largest()[0];
    assert_eq!(row["id"], result);
    assert_eq!(row["group"], call);
    assert_eq!(row["preview"], "expected 12, got 17");
    assert!(row["estimated_tokens"].as_u64().unwrap() > 10);
    host.call(
        &["context", "drop", &result.to_string(), &human.to_string()],
        Some(&agent),
    );
    assert!(
        host.call(&["context", "list", "--origin", "human"], Some(&agent))[0]["hidden"] == true
    );
    assert_eq!(largest()[0]["preview"], "[Recorded tool_result]\nok");
    host.call(&["context", "restore", &human.to_string()], Some(&agent));
    let restored = host.call(&["context", "read", &human.to_string()], Some(&agent));
    assert_eq!(restored[0]["origin"], "human");
    assert_eq!(restored[0]["message"]["content"], "Approved after slides");
}

#[test]
fn context_overflow_retries_once_and_only_commits_a_successful_reduction() {
    let host = Host::new("overflow");
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat >> requests
echo >> requests
case "$(cat scenario):$(wc -l < requests)" in
  partial:*) echo 'data: {"type":"text_delta","delta":"partial"}' ;;
  recover:1) ;;
  recover:*) printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\nok\n</reply>\n<stop/>"}]}}'; exit ;;
esac
echo 'data: {"type":"error","error":{"errorMessage":"Input too long (code=context_length_exceeded)"}}'
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    for (scenario, attempts) in [("partial", 1), ("still-full", 2), ("recover", 2)] {
        let agent = host.root();
        let db = host.db();
        let event = |kind, body, data: Value| {
            db.execute(
                "INSERT INTO events(agent,kind,body,time,data) VALUES(?,?,?,1,?)",
                (&agent, kind, body, data.to_string()),
            )
            .unwrap();
            db.last_insert_rowid()
        };
        event("user", "[Recorded tool]\nkeep user", json!({}));
        let imported = event("tool_call", "old command", json!({}));
        let output = event("tool", "old output", json!({}));
        let call = event(
            "assistant",
            "",
            json!({"calls":[{"name":"shell","id":"old-call","arguments":{}}]}),
        );
        let result = event("tool", "old result", json!({"id":"old-call","group":call}));
        event("assistant", "keep decision", json!({}));
        fs::write(host.dir.join("scenario"), scenario).unwrap();
        fs::write(host.dir.join("requests"), "").unwrap();
        host.call(&["agent", "send", &agent, "new task"], None);
        let state = host.call(&["agent", "wait", &agent], None);
        let success = scenario == "recover";
        assert_eq!(state["state"], if success { "idle" } else { "error" });
        let logs = host.call(&["agent", "logs", &agent], None);
        let edits: Vec<_> = logs
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "context")
            .collect();
        assert_eq!(edits.len(), usize::from(success));
        if success {
            assert_eq!(
                edits[0]["data"]["ids"],
                json!([imported, output, call, result])
            );
            host.call(&["agent", "send", &agent, "next task"], None);
            assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
        }
        let requests = fs::read_to_string(host.dir.join("requests")).unwrap();
        assert_eq!(requests.lines().count(), attempts + usize::from(success));
        for (i, request) in requests.lines().enumerate() {
            let messages =
                serde_json::from_str::<Value>(request).unwrap()["context"]["messages"].to_string();
            for s in ["keep user", "keep decision", "new task"] {
                assert_eq!(messages.matches(s).count(), 1);
            }
            for s in ["old command", "old output", "old-call", "old result"] {
                assert_eq!(messages.contains(s), i == 0);
            }
        }
    }
}

#[test]
fn codex_capacity_retries_only_the_unanswered_request_and_stop_cancels_the_wait() {
    let host = Host::new("capacity");
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > latest
cat latest >> requests
echo >> requests
busy() {
    echo "data: {\"type\":\"error\",\"error\":{\"errorMessage\":\"Codex error event: Codex is at capacity, please try again later (code=turn_rate_limit_exceeded) retry-after-ms=$1\"}}"
}
case "$(cat scenario)" in
  refused)
    if [ "$(wc -l < requests)" -eq 1 ]; then
        echo 'ply-http:000:7:Failed to connect to gateway'
        exit 7
    fi
    printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\nconnected\n</reply>\n<stop/>"}]}}' ;;
  ambiguous) echo 'ply-http:000:52:Empty reply from server'; exit 52 ;;
  recover)
    if [ ! -f first ]; then
        mv latest first
        busy 500
    else
        printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\nrecovered\n</reply>\n<stop/>"}]}}'
    fi ;;
  fallback)
    case "$(wc -l < requests)" in
      1) echo 'data: {"type":"error","error":{"errorMessage":"Codex is at capacity (code=turn_rate_limit_exceeded)"}}' ;;
      2) busy invalid ;;
      *) printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\nok\n</reply>\n<stop/>"}]}}' ;;
    esac ;;
  whitespace|whitespace_partial|whitespace_reset|whitespace_stuck)
    scenario=$(cat scenario)
    if [ "$scenario" = whitespace_partial ]; then
        case "$(wc -l < requests)" in
          1)
            sleep .06
            echo 'data: {"type":"text_delta","delta":"visible"}'
            echo 'data: {"type":"text_delta","delta":" [ST"}' ;;
          2)
            echo 'data: {"type":"text_delta","delta":"replacement"}'
            echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"text","text":"replacement"},{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo once >> performed","timeout":2}]}}]}}'
            exit ;;
          4) echo 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"<stop/>"}]}}'; exit ;;
          *) printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\ncomplete\n</reply>\n<stop/>"}]}}'; exit ;;
        esac
    fi
    if [ "$scenario" = whitespace_stuck ]; then
        echo 'data: {"type":"text_delta","delta":"still trying"}'
    fi
    if [ "$scenario" != whitespace ] || [ "$(wc -l < requests)" -eq 1 ]; then
        awk 'BEGIN{for(i=0;i<31;i++) print "data: {\"type\":\"toolcall_delta\",\"contentIndex\":1,\"delta\":\"   \"}"}'
        if [ "$scenario" = whitespace_reset ]; then
            echo 'data: {"type":"toolcall_delta","contentIndex":1,"delta":"x"}'
        fi
        echo 'data: {"type":"toolcall_delta","contentIndex":1,"delta":"   "}'
    fi
    printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\ncomplete\n</reply>\n<stop/>"}]}}' ;;
  cancel) busy 26000 ;;
  partial) echo 'data: {"type":"text_delta","delta":"partial"}'; busy 500 ;;
  permanent) echo 'data: {"type":"error","error":{"errorMessage":"Input too long (code=context_length_exceeded)"}}' ;;
  limited) busy 1 ;;
esac
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let submit = |scenario: &str| {
        fs::write(host.dir.join("scenario"), scenario).unwrap();
        fs::write(host.dir.join("requests"), "").unwrap();
        let agent = host.root();
        host.call(&["agent", "send", &agent, "go"], None);
        agent
    };
    let requests = || {
        fs::read_to_string(host.dir.join("requests"))
            .unwrap()
            .lines()
            .count()
    };
    let agent = submit("recover");
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    assert_eq!(requests(), 2);
    assert_eq!(
        fs::read(host.dir.join("first")).unwrap(),
        fs::read(host.dir.join("latest")).unwrap()
    );
    let logs = host.call(&["agent", "logs", &agent], None);
    let log = logs.as_array().unwrap();
    assert_eq!(log.iter().filter(|e| e["kind"] == "user").count(), 1);
    assert!(
        log.iter()
            .any(|e| e["kind"] == "assistant" && e["body"] == "recovered")
    );
    assert!(!log.iter().any(|e| e["kind"] == "error"));
    let delays = |id: &str| {
        host.call(&["agent", "logs", id], None)
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["data"]["delayMs"].as_u64())
            .collect::<Vec<_>>()
    };
    assert_eq!(delays(&agent), [500]);
    let agent = submit("refused");
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    assert_eq!(requests(), 2);
    assert_eq!(delays(&agent), [1000]);
    assert!(
        host.call(&["agent", "logs", &agent], None)
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "assistant" && e["body"] == "connected")
    );
    for (scenario, attempts, success) in [
        ("whitespace", 2, true),
        ("whitespace_reset", 1, true),
        ("whitespace_partial", 4, true),
        ("whitespace_stuck", 3, false),
    ] {
        let agent = submit(scenario);
        host.call(&["agent", "wait", &agent], None);
        let events = host.call(&["agent", "logs", &agent], None);
        let events = events.as_array().unwrap();
        assert_eq!(requests(), attempts, "{scenario}");
        if scenario == "whitespace_partial" {
            assert_eq!(delays(&agent), [250]);
            assert_eq!(
                fs::read_to_string(host.dir.join("performed")).unwrap(),
                "once\n"
            );
            let mut deltas = String::new();
            for e in events.iter().take_while(|e| e["kind"] != "assistant") {
                if e["kind"] == "delta" {
                    deltas.push_str(e["body"].as_str().unwrap());
                }
            }
            assert_eq!(deltas, "visible");
            let page = host.request(&json!({"op":"transcript","agent":agent}));
            let replies = page["ok"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "assistant")
                .map(|e| e["body"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(replies, ["replacement", "complete"]);
        }
        assert_eq!(
            events
                .iter()
                .any(|e| e["kind"] == "assistant" && e["body"] == "complete"),
            success,
            "{scenario}"
        );
        assert_eq!(
            events.iter().any(|e| e["kind"] == "error"
                && e["body"].as_str().unwrap().contains("repeated whitespace")),
            !success,
            "{scenario}"
        );
    }
    let agent = submit("fallback");
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    assert_eq!(delays(&agent), [1000, 2000]);
    let agent = submit("cancel");
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        let snapshot = host.request(&json!({"op":"desktop","opened":{(agent.as_str()):0}}));
        if snapshot["ok"]["sessions"][0]["activity"]
            .as_str()
            .is_some_and(|s| s.contains("retrying in"))
        {
            break;
        }
        assert!(Instant::now() < end, "{snapshot}");
        std::thread::sleep(Duration::from_millis(10));
    }
    host.call(&["agent", "stop", &agent], None);
    assert_eq!(
        host.call(&["agent", "wait", &agent], None)["state"],
        "interrupted"
    );
    assert_eq!(requests(), 1);
    assert_eq!(delays(&agent), [26000]);
    for (scenario, attempts) in [
        ("partial", 1),
        ("permanent", 1),
        ("ambiguous", 1),
        ("limited", 11),
    ] {
        let agent = submit(scenario);
        assert_eq!(
            host.call(&["agent", "wait", &agent], None)["state"],
            "error"
        );
        assert_eq!(requests(), attempts, "{scenario}");
    }
}

#[test]
fn stop_confirmation_is_private_bounded_and_rearmed_by_work() {
    let host = Host::new("stop-check");
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat >> requests
echo >> requests
case "$(cat scenario):$(wc -l < requests)" in
  marked:1)
    printf '%s\n' 'data: {"type":"text_delta","delta":"<rep"}'
    sleep .08
    printf '%s\n' 'data: {"type":"text_delta","delta":"ly>\nLook at `<stop/>` here.\n</reply>\n<st"}'
    sleep .08
    printf '%s\n' 'data: {"type":"text_delta","delta":"op/>  "}'
    text='<reply>\nLook at `<stop/>` here.\n</reply>\n<stop/>  ' ;;
  plain:1|notice:1)
    printf '%s\n' 'data: {"type":"text_delta","delta":"Ready for review.\n<st"}'
    printf '%s\n' 'data: {"type":"text_delta","delta":"op/>"}'
    text='Ready for review.\n<stop/>' ;;
  native:1)
    echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"Ready for review.","textSignature":"{\"v\":1,\"phase\":\"final_answer\"}"}]}}'
    exit ;;
  check:1|work:1|cancel:1) text="First reply" ;;
  work:2)
    printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"text","text":"Working\n<stop/>"},{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo performed >> work","timeout":2}]}}]}}'
    exit ;;
  work:3) text="Completed the work" ;;
  native:2|work:4) text='<reply>\nReady for review.\n</reply>\n<stop/>' ;;
  check:2|quiet:4) text="<stop/>" ;;
  cancel:2) touch confirming; exec sleep 15 ;;
  unmarked:1|unmarked:2) text="Unmarked" ;;
  silent:1) text="<stop/>" ;;
  quiet:1) text="Checking the notice." ;;
  quiet:2|background:3|visible:3|notifying:3)
    echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"finish","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo finished >> $(cat scenario).result","timeout":2}]}}]}}'
    exit ;;
  quiet:3|background:4|visible:4|notifying:4) text='<reply>\nDone\n</reply>\n<stop/>' ;;
  notifying:1)
    echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"start","name":"shell","arguments":{"parallel":false,"commands":[{"command":"ply job run sleep 60","timeout":2}]}}]}}'
    exit ;;
  background:1|visible:1)
    echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"start","name":"shell","arguments":{"parallel":false,"commands":[{"command":"ply job run --no-wake true","timeout":2}]}}]}}'
    exit ;;
  background:2) text="<stop/>" ;;
  visible:2|notifying:2) text='<reply>\nStarted\n</reply>\n<stop/>' ;;
  *) exit 5 ;;
esac
printf 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"%s"}]}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let peer = host.root();
    for (scenario, attempts) in [
        ("marked", 1),
        ("plain", 1),
        ("notice", 1),
        ("native", 2),
        ("check", 2),
        ("unmarked", 2),
        ("work", 4),
        ("silent", 1),
        ("quiet", 4),
        ("background", 4),
        ("visible", 4),
        ("notifying", 4),
        ("cancel", 2),
    ] {
        let agent = host.root();
        fs::write(host.dir.join("requests"), "").unwrap();
        fs::write(host.dir.join("scenario"), scenario).unwrap();
        host.call(
            &["agent", "send", &agent, "start"],
            matches!(scenario, "silent" | "quiet" | "background" | "notice").then_some(&peer),
        );
        if scenario == "cancel" {
            host.wait_for_file("confirming");
            host.call(&["agent", "stop", &agent], None);
        }
        let state = host.call(&["agent", "wait", &agent], None);
        assert_eq!(
            state["state"],
            if scenario == "cancel" {
                "interrupted"
            } else {
                "idle"
            },
            "{scenario}"
        );
        let requests: Vec<Value> = fs::read_to_string(host.dir.join("requests"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(requests.len(), attempts, "{scenario}");
        if attempts > 1 {
            let check = match scenario {
                "background" | "visible" | "notifying" => 2,
                "quiet" => 1,
                _ => requests.len() - 1,
            };
            let last = requests[check]["context"]["messages"]
                .as_array()
                .unwrap()
                .last()
                .unwrap();
            let check_text = last["content"][0]["text"].as_str().unwrap();
            assert!(check_text.contains("unfinished work"));
            if scenario == "notifying" {
                assert!(!check_text.contains("No active wake"));
            }
            assert_eq!(
                check_text.contains("temporary progress"),
                matches!(
                    scenario,
                    "native" | "work" | "check" | "unmarked" | "quiet" | "cancel"
                ),
                "{scenario}"
            );
        }
        let log = host.call(&["agent", "logs", &agent], None);
        let events = log.as_array().unwrap();
        assert_eq!(events.iter().filter(|e| e["kind"] == "user").count(), 1);
        let bodies = |kind| {
            events
                .iter()
                .filter(|e| e["kind"] == kind)
                .map(|e| e["body"].as_str().unwrap())
                .collect::<Vec<_>>()
        };
        match scenario {
            "marked" => {
                assert_eq!(bodies("delta").concat(), "Look at `<stop/>` here.\n");
                assert_eq!(bodies("assistant"), ["Look at `<stop/>` here."]);
            }
            "plain" | "notice" => {
                assert_eq!(bodies("delta").concat(), "Ready for review.\n");
                let page = host.request(&json!({"op":"transcript","agent":agent}));
                let answer = page["ok"]["events"].as_array().unwrap().last().unwrap();
                assert_eq!(answer["body"], "Ready for review.");
                let phase = if scenario == "notice" {
                    "progress"
                } else {
                    "reply"
                };
                assert_eq!(answer["reply_phase"], phase);
            }
            "native" => {
                let page = host.request(&json!({"op":"transcript","agent":agent}));
                let rows = page["ok"]["events"].as_array().unwrap();
                let phases: Vec<_> = rows
                    .iter()
                    .filter(|e| e["kind"] == "assistant")
                    .map(|e| e["reply_phase"].as_str().unwrap())
                    .collect();
                assert_eq!(phases, ["progress", "reply"]);
            }
            "check" => {
                assert_eq!(bodies("assistant"), ["First reply"]);
                let first = events.iter().find(|e| e["kind"] == "assistant").unwrap();
                assert_eq!(first["data"]["reply_phase"], "progress");
            }
            "work" => {
                assert_eq!(
                    fs::read_to_string(host.dir.join("work")).unwrap(),
                    "performed\n"
                );
                let working = events.iter().find(|e| e["body"] == "Working").unwrap();
                assert_eq!(working["data"]["reply_phase"], "progress");
                let replies: Vec<_> = events
                    .iter()
                    .filter(|e| e["data"]["reply_phase"] == "reply" && e["kind"] == "assistant")
                    .map(|e| e["body"].as_str().unwrap())
                    .collect();
                assert_eq!(replies, ["Ready for review."]);
            }
            "silent" => {
                assert!(bodies("delta").is_empty() && bodies("assistant").concat().is_empty())
            }
            "quiet" | "background" | "visible" | "notifying" => {
                assert_eq!(
                    fs::read_to_string(host.dir.join(format!("{scenario}.result"))).unwrap(),
                    "finished\n"
                );
                assert_eq!(bodies("assistant").last(), Some(&"Done"));
                assert!(!bodies("assistant").concat().contains("NO_REPLY"));
                if matches!(scenario, "background" | "visible") {
                    assert!(requests[2].to_string().contains("will not wake you"));
                }
                if scenario == "notifying" {
                    let job: String = host
                        .db()
                        .query_row("SELECT id FROM jobs WHERE owner=?", [&agent], |r| r.get(0))
                        .unwrap();
                    let follow_up = || {
                        let page = host
                            .request(&json!({"op":"desktop","opened":{(&agent):0},"usage":false}));
                        page["ok"]["sessions"][0]["next_check"].clone()
                    };
                    assert!(follow_up().is_null());
                    host.call(&["job", "mute", &job], Some(&agent));
                    assert_eq!(follow_up(), 0);
                    host.call(&["job", "stop", &job], Some(&agent));
                }
            }
            _ => {}
        }
    }
}

#[test]
fn last_job_notice_checks_the_goal_even_without_a_tool_call() {
    let host = Host::new("last-wake");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > input
if grep -q 'No active wake' input; then
    echo checked >> checks
    text='<reply>\nDelivery confirmed.\n</reply>\n<stop/>'
else
    echo noticed >> notices
    text='<stop/>'
fi
printf 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"%s"}]}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let pending = host.call(&["job", "run", "sleep 60"], Some(&agent));
    host.call(&["job", "run", "true"], Some(&agent));
    host.wait_for_file("notices");
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    assert!(!host.dir.join("checks").exists());
    fs::remove_file(host.dir.join("notices")).unwrap();
    host.call(
        &["job", "stop", pending["id"].as_str().unwrap()],
        Some(&agent),
    );
    host.wait_for_file("notices");
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    assert_eq!(
        fs::read_to_string(host.dir.join("checks")).unwrap(),
        "checked\n"
    );
    let page = host.request(&json!({"op":"transcript","agent":agent}));
    let answer = page["ok"]["events"].as_array().unwrap().last().unwrap();
    assert_eq!(answer["reply_phase"], "reply");
    assert_eq!(answer["body"], "Delivery confirmed.");
}

#[test]
fn agent_with_killed_parent_keeps_background_wake_notes_private() {
    let host = Host::new("killed-parent");
    let dead_parent = host.root();
    let child = host.root();
    let peer = host.root();
    let db = rusqlite::Connection::open(host.dir.join("sessions.db")).unwrap();
    db.execute(
        "UPDATE agents SET state='killed' WHERE id=?",
        [&dead_parent],
    )
    .unwrap();
    db.execute(
        "UPDATE agents SET parent=? WHERE id=?",
        [&dead_parent, &child],
    )
    .unwrap();
    let curl = host.dir.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > input
printf '%s\n' 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"<stop/>Tube\n<stop/>"}]}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &child, "P1 reproduced"], Some(&peer));
    assert_eq!(host.call(&["agent", "wait", &child], None)["state"], "idle");
    let input = fs::read_to_string(host.dir.join("input")).unwrap();
    assert!(!input.contains("You are a subagent."));
    let page = host.request(&json!({"op":"transcript","agent":child}));
    let rows = page["ok"]["events"].as_array().unwrap();
    assert!(rows.iter().all(|r| r["reply_phase"] != "reply"));
    assert_eq!(rows.last().unwrap()["reply_phase"], "progress");
}

#[test]
fn expired_job_cannot_skip_the_goal_check_with_a_visible_update() {
    let host = Host::new("expired-wake");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > input
case "$(cat input)" in
  *'Private check:'*)
    test ! -e check
    cp input check
    echo 'data: {"type":"done","message":{"stopReason":"toolUse","content":[{"type":"toolCall","id":"resume","name":"shell","arguments":{"parallel":false,"commands":[{"command":"ply schedule add --agent $PLY_AGENT --at 4102444800000 recheck","timeout":2}]}}]}}'
    exit ;;
  *'code 124'*)
    if [ ! -e inspected ]; then
        echo 'data: {"type":"done","message":{"stopReason":"toolUse","content":[{"type":"toolCall","id":"inspect","name":"shell","arguments":{"parallel":false,"commands":[{"command":"touch inspected","timeout":2}]}}]}}'
        exit
    elif [ ! -e check ]; then
        text='<reply>\nPreparation passed. Still waiting on a peer.\n</reply>\n<stop/>'
    else
        text='<stop/>'
    fi ;;
  *) text='<stop/>' ;;
esac
printf 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"%s"}]}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(
        &["agent", "send", &agent, "Prepare and deliver the package"],
        None,
    );
    host.call(&["agent", "wait", &agent], None);
    host.call(&["job", "run", "sh", "-c", "exit 124"], Some(&agent));
    host.wait_for_file("inspected");
    let state = host.call(&["agent", "wait", &agent], None);
    assert_eq!(state["state"], "idle");
    assert!(
        host.dir.join("check").exists(),
        "stopped without checking the outstanding goal"
    );
    let check = fs::read_to_string(host.dir.join("check")).unwrap();
    assert!(check.contains("Prepare and deliver the package"));
    assert!(check.contains("No active wake"));
    let schedules = host.call(&["schedule", "list"], Some(&agent));
    assert_eq!(schedules.as_array().unwrap().len(), 1);
    assert_eq!(schedules[0]["target"], agent);
    assert_eq!(schedules[0]["enabled"], true);
    let log = host.call(&["agent", "logs", &agent], None);
    assert_eq!(
        log.as_array()
            .unwrap()
            .iter()
            .filter(|e| e["data"]["reply_phase"] == "reply" && e["kind"] == "assistant")
            .count(),
        1
    );
}

#[test]
fn replies_remain_visible_through_tools_and_replay_once() {
    let host = Host::new("xml-reply");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
if [ ! -e request ]; then
    cat > request
    printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"text","text":"Checking\n<reply>\nOnline.\n\n| A | B |\n|---|---|\n| x | y |\n</reply>\nTesting\n<reply>\nUse `<stop/>` literally.\n</reply>"},{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo once >> effect","timeout":2}]}}]}}'
elif [ ! -e replay ]; then
    cat > replay
    printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\nComplete.\n</reply>Finishing\n<stop/>"}]}}'
elif grep -q 'Private check:'; then
    echo 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"<stop/>"}]}}'
else
    exit 1
fi
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "Check the service"], None);
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    assert_eq!(
        fs::read_to_string(host.dir.join("effect")).unwrap(),
        "once\n"
    );
    let replay: Value =
        serde_json::from_slice(&fs::read(host.dir.join("replay")).unwrap()).unwrap();
    let messages = replay["context"]["messages"].as_array().unwrap();
    assert_eq!(
        messages.iter().filter(|m| m["role"] == "assistant").count(),
        1
    );
    assert_eq!(messages.last().unwrap()["role"], "toolResult");
    let fork =
        host.request(&json!({"op":"fork","key":"xml-fork","args":[agent]}))["ok"]["id"].clone();
    for id in [json!(agent), fork] {
        let page = host.request(&json!({"op":"transcript","agent":id}));
        let rows = page["ok"]["events"].as_array().unwrap();
        let replies: Vec<_> = rows
            .iter()
            .filter(|r| r["reply_phase"] == "reply")
            .collect();
        assert_eq!(replies.len(), 3);
        assert_eq!(
            replies[0]["body"],
            "Online.\n\n| A | B |\n|---|---|\n| x | y |"
        );
        assert_eq!(replies[1]["body"], "Use `<stop/>` literally.");
        assert_eq!(replies[1]["calls"], 1);
        assert_eq!(replies[2]["body"], "Complete.");
        assert_eq!(rows.last().unwrap()["reply_phase"], "progress");
    }
}

#[test]
fn foreground_yield_delivers_one_late_result_without_repeating_the_batch() {
    let host = Host::new("shell-yield");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r##"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat >> requests
echo >> requests
case $(wc -l < requests) in
  1) printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"early","name":"shell","arguments":{"parallel":false,"commands":[{"command":"# yield 5s\nprintf EARLY","timeout":6}]}}]}}' ;;
  2) printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"slow","name":"shell","arguments":{"parallel":false,"commands":[{"command":"# yield 0.02s\necho once >> effects; while [ ! -f release ]; do sleep .01; done; printf LATE","timeout":5},{"command":"printf NEXT"}]}}]}}' ;;
  *) touch release; printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}' ;;
esac
"##).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "start"], None);
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let logs = host.call(&["agent", "logs", &agent], None);
    let results: Vec<Value> = logs
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "tool" || e["kind"] == "tool_result")
        .map(|e| serde_json::from_str(e["body"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["results"][0]["stdout"], "EARLY");
    assert_eq!(results[1]["status"], "backgrounded");
    assert_eq!(results[2]["background_call"], "slow");
    assert_eq!(results[2]["results"][0]["stdout"], "LATE");
    assert_eq!(results[2]["results"][1]["stdout"], "NEXT");
    assert_eq!(
        fs::read_to_string(host.dir.join("effects")).unwrap(),
        "once\n"
    );
}

#[test]
fn parallel_commands_reach_the_model_as_they_finish() {
    let host = Host::new("parallel-results");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat >> requests
echo >> requests
case $(wc -l < requests) in
  1) echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"batch","name":"shell","arguments":{"parallel":true,"commands":[{"command":"while [ ! -f last ]; do sleep .01; done; printf THIRD","timeout":4},{"command":"printf FIRST; exit 7","timeout":4},{"command":"while [ ! -f next ]; do sleep .01; done; printf SECOND","timeout":4}]}}]}}' ;;
  2) touch next ;;
  3) touch last ;;
  5) echo 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"<stop/>"}]}}'; exit ;;
esac
if [ "$(wc -l < requests)" -gt 1 ]; then
    printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\nReceived\n</reply>\n<stop/>"}]}}'
fi
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "start"], None);
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let requests = fs::read_to_string(host.dir.join("requests")).unwrap();
    let mut turns = requests.lines().skip(1);
    for (index, text, left) in [(1, "FIRST", 2), (2, "SECOND", 1), (0, "THIRD", 0)] {
        let request: Value = serde_json::from_str(turns.next().unwrap()).unwrap();
        let messages = request["context"]["messages"].as_array().unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["toolCallId"] == "batch")
                .count(),
            1
        );
        let last = messages.last().unwrap();
        let text_block = last["content"][0]["text"].as_str().unwrap();
        let result: Value = serde_json::from_str(text_block.lines().last().unwrap()).unwrap();
        assert_eq!(result["remaining"], left);
        assert_eq!(result["isError"], index == 1);
        assert_eq!(result["results"].as_array().unwrap().len(), 1);
        assert_eq!(result["results"][0]["index"], index);
        assert_eq!(result["results"][0]["stdout"], text);
        if left < 2 {
            assert_eq!(result["background_call"], "batch");
        }
    }
    assert!(turns.next().unwrap().contains("Private check:"));
    assert!(turns.next().is_none());
}

#[test]
fn subagent_checks_for_missing_local_replies_only_after_direct_messages() {
    let host = Host::new("direct-child");
    let parent = host.root();
    let child = host.call(
        &[
            "agent", "spawn", "--title", "SCOUT", "-m", "astra", "-e", "high",
        ],
        Some(&parent),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
input=$(cat)
text='<stop/>'
case "$input" in
  *'finished: idle.'*) ;;
  *'Parent IPC is internal.'*)
    echo checked >> checks
    case "$input" in
      *'stay silent'*) ;;
      *) text='<reply>\nStill building.\n</reply>\n<stop/>' ;;
    esac ;;
  *'stay silent'*) ;;
  *'publish once'*) text='<reply>\nAlready answered.\n</reply>\nWorking\n<stop/>' ;;
  *'start work'*)
    if [ ! -e started ]; then
      printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"text","text":"<reply>\nStarted.\n</reply>\nWorking"},{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"touch started; while [ ! -f release ]; do sleep .02; done","timeout":10}]}}]}}'
      exit
    fi ;;
esac
printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"%s"}],"stopReason":"stop"}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let wait = || {
        for id in [&child, &parent] {
            assert_eq!(host.call(&["agent", "wait", id], None)["state"], "idle");
        }
    };
    host.call(&["agent", "send", &child, "Is the worker active?"], None);
    wait();
    host.call(&["agent", "send", &child, "internal update"], Some(&parent));
    wait();
    host.call(&["agent", "send", &child, "start work"], None);
    host.wait_for_file("started");
    host.call(
        &["agent", "send", &child, "How far along is the build?"],
        None,
    );
    host.call(&["agent", "send", &child, "internal update"], Some(&parent));
    fs::write(host.dir.join("release"), "").unwrap();
    wait();
    host.call(&["agent", "send", &child, "publish once"], None);
    wait();
    host.call(&["agent", "send", &child, "stay silent"], None);
    wait();
    let page = host.request(&json!({"op":"transcript","agent":child}));
    let replies: Vec<_> = page["ok"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["reply_phase"] == "reply")
        .map(|row| row["body"].as_str().unwrap())
        .collect();
    assert_eq!(
        replies,
        [
            "Still building.",
            "Started.",
            "Still building.",
            "Already answered."
        ]
    );
    assert_eq!(
        fs::read_to_string(host.dir.join("checks"))
            .unwrap()
            .lines()
            .count(),
        3
    );
}

#[test]
fn subagent_completion_wakes_parent_each_time_without_replaying_old_replies() {
    let host = Host::new("parent-completion");
    let parent = host.root();
    let child = host.call(
        &[
            "agent", "spawn", "--title", "SCOUT", "-m", "astra", "-e", "high",
        ],
        Some(&parent),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
input=$(cat)
case "$input" in
  *'finished: idle.'*) echo "$input" >> parent; text='<stop/>' ;;
  *'silent pass'*) text='<stop/>' ;;
  *'second pass'*) text='second finding\n<stop/>' ;;
  *) text='<reply>\nfirst finding\n</reply>\n<stop/>' ;;
esac
printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"%s"}],"stopReason":"stop"}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    for (i, prompt) in ["first pass", "second pass", "silent pass"]
        .iter()
        .enumerate()
    {
        if i == 1 {
            host.call(&["agent", "watch", &child], Some(&parent));
        }
        host.call(&["agent", "send", &child, prompt], Some(&parent));
        assert_eq!(host.call(&["agent", "wait", &child], None)["state"], "idle");
        assert_eq!(
            host.call(&["agent", "wait", &parent], None)["state"],
            "idle"
        );
        let log = host.call(&["agent", "logs", &parent], None);
        let events = log.as_array().unwrap();
        let notices: Vec<_> = events.iter().filter(|e| e["kind"] == "user").collect();
        assert_eq!(notices.len(), i + 1);
        let notice = notices[i];
        let body = notice["body"].as_str().unwrap();
        assert!(
            body.starts_with(&format!("SCOUT ({child}) finished: idle.")),
            "{body}"
        );
        assert_eq!(body.contains("first finding"), i == 0);
        assert_eq!(body.contains("second finding"), i == 1);
        assert_eq!(notice["data"]["sender"], child);
        assert_eq!(
            events
                .iter()
                .filter(|e| e["kind"] == "delivery" && e["data"]["seq"] == notice["seq"])
                .count(),
            1
        );
        assert!(
            !events
                .iter()
                .any(|e| e["kind"] == "assistant" && e["data"]["reply_phase"] == "reply")
        );
    }
    let requests = fs::read_to_string(host.dir.join("parent")).unwrap();
    assert!(requests.contains("first finding") && requests.contains("second finding"));
}

#[test]
fn scheduled_check_and_job_notice_arrive_during_a_blocked_tool() {
    let host = Host::new("notice-during-tool");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl,r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > request
if [ ! -f first ]; then
    touch first
    echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo started >> effects; while [ ! -f release ]; do sleep .02; done; printf FINAL_%s OUTPUT","timeout":15}]}}]}}'
else
    if grep -q 'background_call' request; then
        cp request final
    elif grep -q 'scheduled lookup' request && grep -q 'Output: ply job logs' request; then
        cp request notified
    elif grep -q 'scheduled lookup' request; then
        cp request checked
    fi
    echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
fi
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "start"], None);
    host.wait_for_file("effects");
    host.call(
        &[
            "schedule",
            "add",
            "--agent",
            &agent,
            "--at",
            "1",
            "scheduled lookup",
        ],
        Some(&agent),
    );
    host.wait_for_file("checked");
    host.call(&["job", "run", "true"], Some(&agent));
    host.wait_for_file("notified");
    fs::write(host.dir.join("release"), "").unwrap();
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let last = fs::read_to_string(host.dir.join("final")).unwrap();
    for needle in ["scheduled lookup", "Output: ply job logs", "FINAL_OUTPUT"] {
        assert_eq!(last.matches(needle).count(), 1, "{needle}");
    }
    assert_eq!(
        fs::read_to_string(host.dir.join("effects")).unwrap(),
        "started\n"
    );
}

#[test]
fn stockholm_clock_uses_event_time_and_preserves_old_prefix_across_restarts() {
    let mut host = Host::new("clock");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
cat > "$PLY_HOME/request"
echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let db = host.db();
    let event = |at: &str, kind: &str, text: &str| {
        db.execute(
            "INSERT INTO events(agent,kind,body,time) VALUES(?,?,?,unixepoch(?)*1000)",
            (&agent, kind, text, at),
        )
        .unwrap();
    };
    event("2026-03-28 22:58:00", "user", "legacy");
    db.execute("DELETE FROM settings WHERE key='clock_after'", [])
        .unwrap();
    host.crash();
    host.start();
    event("2026-03-28 22:59:59", "user", "before midnight");
    event("2026-03-28 23:00:00", "user", "next day");
    event("2026-03-29 00:59:59", "tool_result", "last winter second");
    event("2026-03-29 01:00:00", "user", "summer");
    event("2026-10-25 00:15:00", "user", "first occurrence");
    event("2026-10-25 01:15:00", "user", "second occurrence");
    let request = |h: &Host| {
        h.call(&["agent", "send", &agent, "resume"], None);
        assert_eq!(h.call(&["agent", "wait", &agent], None)["state"], "idle");
        let body: Value =
            serde_json::from_slice(&fs::read(h.dir.join("request")).unwrap()).unwrap();
        body["context"]["messages"].as_array().unwrap().clone()
    };
    let first = request(&host);
    let text = |i: usize| first[i]["content"][0]["text"].as_str().unwrap();
    assert_eq!(text(0), "legacy");
    assert_eq!(
        text(1),
        "[2026-03-28 23:59:59 Europe/Stockholm +01:00]\nbefore midnight"
    );
    assert_eq!(
        text(2),
        "[2026-03-29 00:00:00 Europe/Stockholm +01:00]\nnext day"
    );
    assert_eq!(
        text(3),
        "[01:59:59]\n[Recorded tool_result]\nlast winter second"
    );
    assert_eq!(
        text(4),
        "[2026-03-29 03:00:00 Europe/Stockholm +02:00]\nsummer"
    );
    assert_eq!(
        text(5),
        "[2026-10-25 02:15:00 Europe/Stockholm +02:00]\nfirst occurrence"
    );
    assert_eq!(
        text(6),
        "[2026-10-25 02:15:00 Europe/Stockholm +01:00]\nsecond occurrence"
    );
    host.crash();
    host.start();
    assert!(request(&host).starts_with(&first));
    assert_eq!(
        db.query_row(
            "SELECT body FROM events WHERE agent=? AND kind='tool_result'",
            [&agent],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "last winter second"
    );
}

#[test]
fn a_user_question_during_a_worker_update_needs_a_real_answer() {
    let host = Host::new("mixed-question");
    let agent = host.root();
    let peer = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > input
if ! test -f working; then
    touch working
    while ! test -f release; do sleep .01; done
    text='<stop/>'
elif grep -q 'Private check:' input; then
    text='<reply>\nOffline reading works. Sending is not ready.\n</reply>\n<stop/>'
else
    text='The checks are still running.\n<stop/>'
fi
printf 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"%s"}]}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "worker update"], Some(&peer));
    host.wait_for_file("working");
    host.call(
        &[
            "agent",
            "send",
            &agent,
            "--steer",
            "Can I read and send offline?",
        ],
        None,
    );
    fs::write(host.dir.join("release"), "").unwrap();
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let page = host.request(&json!({"op":"transcript","agent":agent}));
    let replies: Vec<_> = page["ok"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["reply_phase"] == "reply")
        .map(|e| e["body"].as_str().unwrap())
        .collect();
    assert_eq!(replies, ["Offline reading works. Sending is not ready."]);
}

#[test]
fn queued_messages_reach_the_next_model_step_without_interrupting_a_running_tool() {
    let host = Host::new("queued-at-tool");
    let agent = host.root();
    let peer = host.root();
    let worker = host.call(
        &[
            "agent", "spawn", "--notify", "--title", "PROBE", "-m", "astra", "-e", "high",
        ],
        Some(&agent),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
if [ ! -f first ]; then
    cat > first
    echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"touch running; while [ ! -f release ]; do sleep .01; done; echo completed","timeout":8}]}}]}}'
elif tee incoming | grep -q 'worker task'; then
    printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\nprobe result\n</reply>\n<stop/>"}]}}'
elif grep -q 'Private check:' incoming; then
    echo 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"<stop/>"}]}}'
else
    cat incoming >> later
    echo >> later
    printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\ndone\n</reply>\n<stop/>"}]}}'
fi
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let snapshot = || host.request(&json!({"op":"desktop","opened":{(agent.as_str()):0}}));
    host.call(&["agent", "send", &agent, "start"], None);
    let end = Instant::now() + Duration::from_secs(8);
    while !host.dir.join("running").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    host.call(&["agent", "send", &agent, "--queue", "alert"], None);
    host.db()
        .execute(
            "UPDATE events SET time=time-75000 WHERE agent=? AND body='alert'",
            [&agent],
        )
        .unwrap();
    host.call(&["agent", "send", &agent, "peer update"], Some(&peer));
    host.call(&["agent", "send", &worker, "worker task"], Some(&agent));
    assert_eq!(
        host.call(&["agent", "wait", &worker], None)["state"],
        "idle"
    );
    assert_eq!(
        snapshot()["ok"]["queued"][&agent],
        json!(["Queued · alert"])
    );
    fs::write(host.dir.join("release"), "").unwrap();
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    assert!(snapshot()["ok"]["queued"][&agent].is_null());
    let later = fs::read_to_string(host.dir.join("later")).unwrap();
    let next: Value = serde_json::from_str(later.lines().next().unwrap()).unwrap();
    let messages = &next["context"]["messages"];
    assert_eq!(messages[2]["role"], "toolResult");
    assert!(
        messages[2]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("completed")
    );
    let stamped = |idx: usize| {
        let msg = &messages[idx];
        let (label, body) = msg["content"][0]["text"]
            .as_str()
            .unwrap()
            .split_once('\n')
            .unwrap();
        let local = jiff::Timestamp::from_millisecond(msg["timestamp"].as_i64().unwrap())
            .unwrap()
            .in_tz("Europe/Stockholm")
            .unwrap();
        assert!(label.contains(&local.strftime("%T").to_string()), "{label}");
        body
    };
    assert!(stamped(2).contains("completed"));
    let (delay, message) = stamped(3).split_once('\n').unwrap();
    assert!(
        delay.starts_with("[Queued 7") && delay.ends_with("s before delivery]"),
        "{delay}"
    );
    assert_eq!(message, "alert");
    assert_eq!(stamped(4), format!("[From {peer}]\npeer update"));
    assert_eq!(
        stamped(5),
        format!(
            "[From {worker}]\nPROBE ({worker}) finished: idle. Read with ply agent logs {worker}\nprobe result"
        )
    );
    assert_eq!(messages.as_array().unwrap().len(), 6);
    assert_eq!(later.lines().count(), 1);
}

#[test]
fn grouped_sessions_include_all_ply_roots_and_search_archives_without_children() {
    let host = Host::new("session-groups");
    host.db()
        .execute_batch(
            "INSERT INTO agents(id,title,cwd,model,effort,created,updated,parent,source) VALUES
         ('archived','needle','/','','',0,4,NULL,'history'),
         ('child','needle','/','','',0,3,'root','history'),
         ('continued','needle','/','','',0,2,NULL,'history'),
         ('root','needle','/','','',0,1,NULL,NULL);
         INSERT INTO events(seq,agent,kind,body,time,data) VALUES
         (1,'continued','user','prompt',0,NULL),
         (2,'root','delivery','',0,NULL),
         (3,'root','assistant','Which option?',0,NULL),
         (4,'root','end','',0,'{\"state\":\"idle\",\"seq\":2}');
         INSERT INTO inbox(seq,agent,mode,state) VALUES(1,'continued','queue','done');",
        )
        .unwrap();
    let page = |query: &str| {
        host.request(&json!({"op":"sessions","grouped":true,"query":query,"limit":100}))["ok"]
            .take()
    };
    let result = page("");
    assert_eq!(result["grouped"], true);
    assert_eq!(result["rows"].as_array().unwrap().len(), 2);
    assert_eq!(result["rows"][0]["id"], "continued");
    assert_eq!(result["rows"][1]["inferred"], "done");
    assert_eq!(
        host.request(&json!({"op":"jev-status","enabled":true}))["ok"],
        true
    );
    assert_eq!(page("")["rows"][1]["inferred"], "waiting_user");
    assert_eq!(result["rows"][1]["notice"], 3);
    for query in ["needle", "title:needle", "title:"] {
        let result = page(query);
        assert_eq!(result["rows"].as_array().unwrap().len(), 3);
        assert_eq!(result["rows"][0]["id"], "archived");
    }
}

#[test]
fn sessions_page_by_activity_then_id() {
    let host = Host::new("session-pages");
    let db = host.db();
    db.execute_batch(
        "INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES
        ('a','needle','/','','',0,10),('b','needle','/','','',0,10),('c','other','/','','',0,9);
        INSERT INTO events(agent,kind,body,time) VALUES ('c','user','a needle',0);",
    )
    .unwrap();
    let page = |query: &str, after: Value| {
        host.request(&json!({"op":"sessions","query":query,"limit":1,"after":after}))["ok"].take()
    };
    for query in ["", "title:needle", "needle"] {
        let first = page(query, Value::Null);
        assert_eq!(first["rows"].as_array().unwrap().len(), 1);
        assert_eq!(first["rows"][0]["id"], "a");
        let second = page(query, first["next"].clone());
        assert_eq!(second["rows"][0]["id"], "b");
        if query.starts_with("title:") {
            assert!(second["next"].is_null());
        } else {
            let third = page(query, second["next"].clone());
            assert_eq!(third["rows"][0]["id"], "c");
            assert_eq!(third["rows"][0]["steps"], 1);
            assert!(third["next"].is_null());
            if !query.is_empty() {
                assert_eq!(third["rows"][0]["snippet"], "a needle");
            }
        }
    }

    db.execute(
        "UPDATE agents SET title='Needlework',updated=11 WHERE id='b'",
        [],
    )
    .unwrap();
    for query in ["title: NEEDLE", "NEEDLE"] {
        let first = page(query, Value::Null);
        assert_eq!(first["rows"][0]["id"], "a");
        assert_eq!(first["rows"][0]["exact"], true);
        assert_eq!(first["next"]["exact"], true);
        let second = page(query, first["next"].clone());
        assert_eq!(second["rows"][0]["id"], "b");
        assert_eq!(second["rows"][0]["exact"], false);
        let legacy = page(query, json!({"updated":10,"id":"a"}));
        assert_eq!(legacy["rows"], second["rows"]);
        if query.starts_with("title:") {
            assert!(second["next"].is_null());
        } else {
            assert_eq!(second["next"]["exact"], false);
            let third = page(query, second["next"].clone());
            assert_eq!(third["rows"][0]["id"], "c");
            assert!(third["next"].is_null());
        }
    }
}

#[test]
fn spawn_keeps_model_aliases_for_agents_and_subagents() {
    let host = Host::new("spawn-aliases");
    let parent = host.root();
    let db = host.db();
    for alias in ["neon", "astra", "fable", "opus", "sonnet", "sol"] {
        for caller in [None, Some(parent.as_str())] {
            let agent = host.call(&["agent", "spawn", "-m", alias, "-e", "medium"], caller);
            let stored: String = db
                .query_row(
                    "SELECT model FROM agents WHERE id=?",
                    [agent["id"].as_str().unwrap()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(stored, alias);
        }
    }
}

#[test]
fn desktop_counts_direct_children_without_loading_the_directory() {
    let host = Host::new("children");
    let parent = host.root();
    let child = host.root();
    let open = host.root();
    let db = host.db();
    db.execute(
        "INSERT OR REPLACE INTO agent_panes(agent) VALUES(?)",
        [&open],
    )
    .unwrap();
    for (id, up, state) in [
        (child.clone(), &parent, "running"),
        (open.clone(), &parent, "idle"),
        (host.root(), &child, "running"),
    ] {
        db.execute(
            "UPDATE agents SET parent=?,state=? WHERE id=?",
            (up, state, id),
        )
        .unwrap();
    }
    let poll = || {
        host.request(&json!({"op":"desktop","opened":{(&parent):0},"children":[parent]}))["ok"]
            .take()
    };
    for query in ["", "title:SEARCH", "SEARCH"] {
        let page = host.request(&json!({"op":"sessions","parent":parent,"query":query,"limit":1}))
            ["ok"]
            .take();
        assert_eq!(page["parent"], parent);
        assert!(page["rows"][0]["model"].is_string());
        assert!(page["rows"][0]["effort"].is_string());
        assert_eq!(page["rows"].as_array().unwrap().len(), 1);
        let next = host.request(
            &json!({"op":"sessions","parent":parent,"query":query,"limit":1,"after":page["next"]}),
        )["ok"]
            .take();
        assert_eq!(next["rows"].as_array().unwrap().len(), 1);
        assert!(next["next"].is_null());
        assert!(page["rows"][0]["id"] == child || next["rows"][0]["id"] == child);
    }
    db.execute(
        "UPDATE agents SET title='Coordinator' WHERE id=?",
        [&parent],
    )
    .unwrap();
    let child_view = host.request(&json!({"op":"desktop","opened":{(&child):0}}));
    let sessions = &child_view["ok"]["sessions"];
    assert_eq!(sessions.as_array().unwrap().len(), 1);
    assert_eq!(sessions[0]["parent"], parent);
    assert_eq!(sessions[0]["parent_title"], "Coordinator");
    let live = poll();
    assert!(live["sessions"][0]["parent_title"].is_null());
    assert_eq!(live["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(
        live["children"],
        json!({(&parent):{"count":2,"running":[child]}})
    );
    db.execute("UPDATE agents SET state='idle' WHERE id=?", [&child])
        .unwrap();
    assert_eq!(poll()["children"][&parent], json!({"count":1,"running":[]}));
    db.execute("DELETE FROM agent_panes WHERE agent=?", [open])
        .unwrap();
    assert_eq!(poll()["children"], json!({}));
    let picker = host.request(&json!({"op":"sessions","parent":parent,"query":""}));
    assert_eq!(picker["ok"]["rows"], json!([]));
    db.execute("UPDATE agents SET state='killed' WHERE parent=?", [&parent])
        .unwrap();
    assert_eq!(poll()["children"], json!({}));
    for (query, count) in [("", 0), ("SEARCH", 2), ("title:SEARCH", 2)] {
        let page = host.request(&json!({"op":"sessions","parent":parent,"query":query}));
        assert_eq!(page["ok"]["rows"].as_array().unwrap().len(), count);
    }
    db.execute("UPDATE agents SET parent=NULL WHERE parent=?", [&parent])
        .unwrap();
    assert_eq!(poll()["children"], json!({}));
}

#[test]
fn desktop_indicators_are_optional_and_do_not_block_on_jev() {
    let host = Host::new("indicators");
    let curl = host.dir.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
cat > "$PLY_HOME/asked"
while [ ! -f "$PLY_HOME/release" ]; do sleep 0.01; done
echo '{"answers":{"state":{"type":"choice","choice":"waiting_user"}}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let id = host.root();
    let other = host.root();
    let db = host.db();
    db.execute(
        "INSERT INTO events(agent,kind,body,time) VALUES(?,'assistant','Approval required.',1)",
        [&id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(agent,kind,body,data,time) VALUES(?,'end','',?,2)",
        (&id, json!({"state":"idle","seq":0}).to_string()),
    )
    .unwrap();
    db.execute("UPDATE agents SET state='error' WHERE id=?", [&other])
        .unwrap();
    let req = json!({"op":"desktop","opened":{(&id):0},"indicators":[other]});
    let read = || host.request(&req)["ok"].clone();
    let deadline = Instant::now() + Duration::from_secs(5);
    while read()["indicators"][&id]["state"] != "done" {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!host.dir.join("asked").exists());
    host.request(&json!({"op":"jev-status","enabled":true}));
    read();
    host.wait_for_file("asked");
    let live = read();
    assert_eq!(live["indicators"][&other]["state"], "erroring");
    assert_eq!(live["sessions"][0]["state"], "idle");
    fs::write(host.dir.join("release"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while read()["indicators"][&id]["state"] != "waiting_user" {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn update_waits_for_tools_resumes_once_and_respects_stop() {
    let mut host = Host::new("update-checkpoint");
    let agent = host.root();
    let stopped = host.root();
    let queued = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
input=$(cat)
case "$input" in
    *'server updated'*|*'queued message'*)
        printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\nfinished\n</reply>\n<stop/>"}]}}' ;;
    *)
        echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo running >> running; while [ ! -f release ]; do sleep .01; done; echo completed >> completed","timeout":8}]}}]}}' ;;
esac
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    for id in [&agent, &stopped] {
        host.call(&["agent", "send", id, "start"], None);
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while fs::read_to_string(host.dir.join("running"))
        .unwrap_or_default()
        .lines()
        .count()
        < 2
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let prepare = || host.request(&json!({"op":"prepare-update"}))["ok"].take();
    assert_eq!(prepare()["busy"], 2);
    host.call(&["agent", "send", &queued, "queued message"], None);
    fs::write(host.dir.join("release"), "").unwrap();
    while prepare()["parked"] != 2 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let db = host.db();
    assert_eq!(
        db.query_row("SELECT state FROM inbox WHERE agent=?", [&queued], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "pending"
    );
    db.execute(
        "INSERT INTO settings SELECT 'update_after',max(seq) FROM events",
        [],
    )
    .unwrap();
    host.call(&["agent", "stop", &stopped], None);
    assert_eq!(
        host.call(&["agent", "wait", &stopped], None)["state"],
        "interrupted"
    );
    let mut child = host.child.take().unwrap();
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    assert!(child.wait().unwrap().success());
    host.start();
    for id in [&agent, &queued] {
        assert_eq!(host.call(&["agent", "wait", id], None)["state"], "idle");
    }
    assert_eq!(
        host.call(&["agent", "show", &stopped], None)["state"],
        "interrupted"
    );
    host.crash();
    host.start();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE key LIKE 'update:%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        fs::read_to_string(host.dir.join("completed"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM settings WHERE key='update_after' OR key LIKE 'stop:%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn an_update_does_not_forget_the_users_unanswered_question() {
    let mut host = Host::new("update-question");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > input
if grep -q 'Private check:' input; then
    text='<reply>\nThe page is ready.\n</reply>\n<stop/>'
elif grep -q 'server updated' input; then
    text='My alerts survived the update.\n<stop/>'
else
    touch working
    while :; do sleep .01; done
fi
printf 'data: {"type":"done","message":{"stopReason":"stop","content":[{"type":"text","text":"%s"}]}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "Where is the page?"], None);
    host.wait_for_file("working");
    host.db()
        .execute(
            "INSERT INTO settings SELECT 'update_after',max(seq) FROM events",
            [],
        )
        .unwrap();
    let mut child = host.child.take().unwrap();
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    assert!(child.wait().unwrap().success());
    host.start();
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let page = host.request(&json!({"op":"transcript","agent":agent}));
    let replies: Vec<_> = page["ok"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["reply_phase"] == "reply")
        .map(|e| e["body"].as_str().unwrap())
        .collect();
    assert_eq!(replies, ["The page is ready."]);
}

#[test]
fn restart_only_continues_the_child_that_was_working() {
    let mut host = Host::new("recover-child");
    let parent = host.root();
    let child = || {
        host.call(
            &["agent", "spawn", "-m", "astra", "-e", "high"],
            Some(&parent),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let active = child();
    let idle = child();
    let stopped = child();
    let closed = child();
    host.call(&["agent", "kill", &closed], None);
    let curl = host.dir.join("curl");
    fs::write(&curl,r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
input=$(cat)
case "$input" in
    *'was killed'*|*'finished: interrupted.'*|*'finished: idle.'*) printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<stop/>"}]}}' ;;
    *'server updated'*) printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\ndone\n</reply>\n<stop/>"}]}}' ;;
    *'pause here'*) touch paused; exec sleep 15 ;;
    *) touch working; exec sleep 15 ;;
esac
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &stopped, "pause here"], None);
    host.wait_for_file("paused");
    host.call(&["agent", "stop", &stopped], None);
    host.call(&["agent", "wait", &stopped], None);
    host.call(&["agent", "wait", &parent], None);
    host.call(&["agent", "send", &active, "start"], None);
    host.wait_for_file("working");
    host.crash();
    host.start();
    assert_eq!(
        host.call(&["agent", "wait", &active], None)["state"],
        "idle"
    );
    host.call(&["agent", "wait", &parent], None);
    host.crash();
    host.start();
    let db = host.db();
    let resumed = db
        .prepare("SELECT agent FROM events WHERE key LIKE 'update:%'")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let notices = db
        .prepare("SELECT body FROM events WHERE agent=? AND key LIKE 'finish:%' ORDER BY seq")
        .unwrap()
        .query_map([&parent], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices[0].contains(&format!("({stopped}) finished: interrupted")));
    assert!(notices[1].contains(&format!("({active}) finished: idle")));
    assert!(notices[1].ends_with("\ndone"));
    assert_eq!(resumed, [active]);
    for (id, state) in [(idle, "idle"), (stopped, "interrupted"), (closed, "killed")] {
        assert_eq!(host.call(&["agent", "show", &id], None)["state"], state);
    }
}

#[test]
fn abandoned_update_releases_scheduling_and_recovers_unseen_input() {
    let mut host = Host::new("update-abandoned");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(&curl,r#"#!/bin/sh
cat >> "$PLY_HOME/requests"
printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\nfinished\n</reply>\n<stop/>"}]}}'
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        host.request(&json!({"op":"prepare-update"}))["ok"]["busy"],
        0
    );
    host.call(&["agent", "send", &agent, "first message"], None);
    assert_eq!(
        host.request(&json!({"op":"desktop","opened":{&agent:0},"usage":false}))["ok"]["queued"]
            [&agent],
        json!(["Updating server · first message"])
    );
    let db = host.db();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !host.dir.join("requests").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    host.request(&json!({"op":"prepare-update"}));
    host.call(&["agent", "send", &agent, "unseen message"], None);
    host.crash();
    db.execute_batch(
        "INSERT INTO settings SELECT 'update_after',max(seq) FROM events;
        UPDATE inbox SET state='running' WHERE state='pending';
        UPDATE agents SET state='running';",
    )
    .unwrap();
    host.start();
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let requests = fs::read_to_string(host.dir.join("requests")).unwrap();
    assert!(requests.contains("unseen message"));
    assert!(!requests.contains("server updated"));
}

#[test]
fn dashboard_waits_for_a_capable_desktop_and_reads_only_changed_host_json() {
    let host = Host::new("dashboard");
    let root = host.root();
    let path = host.dir.join("live board.json");
    let args = [
        "ui",
        "dashboard",
        path.to_str().unwrap(),
        "--key",
        "live-board",
    ];
    let queued = host.call(&args, Some(&root));
    assert_eq!(queued["dashboard"], json!(path));
    assert_eq!(host.call(&args, Some(&root)), queued);
    host.call(&["ui", "tab"], Some(&root));
    let mut poll = json!({"op":"desktop","opened":{},"placement_after":0});
    assert_eq!(host.request(&poll)["ok"]["placements"], json!([]));
    poll["dashboard_version"] = 1.into();
    let placements = host.request(&poll)["ok"]["placements"].take();
    assert_eq!(placements.as_array().unwrap().len(), 2);
    assert_eq!(placements[0]["data"]["caller"], root);
    assert_eq!(placements[0]["data"]["dashboard"], json!(path));
    assert_eq!(placements[0]["data"]["direction"], "right");

    let mut read = json!({"op":"dashboard-read","path":path});
    assert!(host.request(&read)["error"].is_string());
    let original = json!({"version":1,"title":"First","groups":[]});
    fs::write(&path, original.to_string()).unwrap();
    let first = host.request(&read)["ok"].take();
    assert_eq!(first["document"], original);
    read["revision"] = first["revision"].clone();
    assert_eq!(host.request(&read), json!({"ok":null}));
    let next = host.dir.join("next");
    fs::write(&next, original.to_string().replace("First", "Other")).unwrap();
    fs::rename(next, &path).unwrap();
    assert_eq!(host.request(&read)["ok"]["document"]["title"], "Other");
    for invalid in ["{", "{}", &" ".repeat(512 * 1024 + 1)] {
        fs::write(&path, invalid).unwrap();
        assert!(host.request(&read)["error"].is_string());
    }
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("/dev/null", &path).unwrap();
    assert!(host.request(&read)["error"].is_string());
    for invalid in [
        "relative.json",
        "/tmp/note.txt",
        "https://example.com/a.json",
    ] {
        assert!(
            !host
                .cmd()
                .args(["ui", "dashboard", invalid])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

#[test]
fn filter_cli_preserves_quoted_queries_and_returns_desktop_json() {
    let host = Host::new("filter-cli");
    let query = r#"(status:waiting_user status:errored) AND -project:"My games""#;
    let child = host
        .cmd()
        .args(["ui", "filter", "save", "needs me", query])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let request = loop {
        let req =
            host.request(&json!({"op":"desktop","opened":{},"commands":true}))["ok"]["command"]
                .take();
        if req.is_object() {
            break req;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(request["filter"], json!({"Save":["needs me", query]}));
    let result = json!({"saved":{"needs me":query},"matches":3});
    host.request(&json!({"op":"command-result","id":request["id"],"result":result}));
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        result
    );
}

#[test]
fn project_cli_targets_the_callers_tab_and_returns_desktop_json() {
    let host = Host::new("project-cli");
    let agent = host.root();
    let child = host
        .cmd()
        .env("PLY_AGENT", &agent)
        .args(["ui", "project", "select", "My app"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let request = loop {
        let req =
            host.request(&json!({"op":"desktop","opened":{},"commands":true}))["ok"]["command"]
                .take();
        if req.is_object() {
            break req;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(request["target"], agent);
    assert_eq!(request["project"], "select");
    assert_eq!(request["key"], "My app");
    let result = json!({"cwd":"/app","project":{"name":"My app","path":"/app"}});
    host.request(&json!({"op":"command-result","id":request["id"],"result":result}));
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        result
    );
}

#[test]
fn historical_revisions_remain_readable_but_agents_cannot_change_them() {
    let host = Host::new("revisions");
    let agent = host.root();
    let db = host.db();
    let event = |kind: &str, body: &str| {
        db.execute(
            "INSERT INTO events(agent,kind,body,time) VALUES(?,?,?,1)",
            (&agent, kind, body),
        )
        .unwrap();
        db.last_insert_rowid()
    };
    event("user", "Which route?");
    event("delivery", "");
    let first = event("assistant", "Take the north route");
    db.execute(
        "INSERT INTO revisions(agent,seq,body,folded,time) VALUES(?,?,'Take the south route',0,2)",
        (&agent, first),
    )
    .unwrap();
    for (op, args) in [
        ("revise", json!([first.to_string(), "south", "east"])),
        ("fold", json!([first.to_string()])),
        ("unfold", json!([first.to_string()])),
    ] {
        let response = host.request(&json!({"op":op,"args":args,"caller":agent}));
        assert!(response["error"].is_string(), "{response}");
    }
    let history =
        host.request(&json!({"op":"revision-history","agent":agent,"seq":first}))["ok"].take();
    db.execute(
        "INSERT INTO events(agent,kind,body,time,data) VALUES(?,'assistant','Still checking',3,?)",
        (&agent, json!({"reply_phase":"progress"}).to_string()),
    )
    .unwrap();
    let progress = db.last_insert_rowid();
    assert!(
        !host
            .cmd()
            .env("PLY_AGENT", &agent)
            .args(["reply", "read", &progress.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    );
    let read = host.call(&["reply", "read", &first.to_string()], Some(&agent));
    assert_eq!(read["body"], "Take the south route");
    assert_eq!(
        host.call(
            &["reply", "read", &format!("{first}..{progress}")],
            Some(&agent)
        ),
        json!([read])
    );
    let versions = host.call(
        &["reply", "read", "--history", &first.to_string()],
        Some(&agent),
    );
    assert_eq!(versions["versions"][0]["body"], "Take the north route");
    assert_eq!(history["versions"][0]["body"], "Take the north route");
    assert_eq!(history["folded"], false);
    assert_eq!(history["body"], "Take the south route");
    let page = host.request(&json!({"op":"transcript","agent":agent}));
    let shown = page["ok"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["seq"] == first)
        .unwrap();
    assert_eq!(shown["body"], history["body"]);
    assert_eq!(shown["folded"], false);
    let original: String = db
        .query_row("SELECT body FROM events WHERE seq=?", [first], |r| r.get(0))
        .unwrap();
    assert_eq!(original, "Take the north route");
}

#[test]
fn desktop_commands_are_discoverable_claimed_once_and_acknowledged() {
    let host = Host::new("commands");
    let agent = host.root();
    let rows = host.call(&["help", "pane"], None);
    assert!(rows.as_str().unwrap().contains("ply ui focus"));
    let rows = host.call(&["--help", "ui"], None);
    assert!(rows.as_str().unwrap().contains("ply ui view"));
    let help = host.call(&["ui", "--help"], None);
    assert_eq!(help, host.call(&["help", "ui"], None));
    let actions = host.call(&["ui", "--help", "session-usage"], None);
    assert!(
        actions
            .as_str()
            .unwrap()
            .contains("ply ui run session-usage")
    );
    assert_eq!(host.call(&["--help", "session-usage"], None), actions);
    let actions = host.call(&["ui", "--help", "help"], None);
    assert!(actions.as_str().unwrap().contains("ply ui run -- help"));
    let scoped = host.call(&["job", "--help", "output"], None);
    let lines = scoped.as_str().unwrap();
    assert!(lines.contains("ply job logs") && lines.contains("ply job read"));
    assert!(lines.lines().all(|l| l.starts_with("ply job ")));
    let missing = host.call(&["--help", "asdasd"], None);
    assert_eq!(
        missing.as_str().unwrap().trim(),
        "No matching local commands."
    );
    let sensitive = host.call(&["help", "quit-ply"], None);
    assert!(
        sensitive
            .as_str()
            .unwrap()
            .contains("[confirmation required]")
    );
    let edit = host.call(&["--help", "published REPLIES"], None);
    assert!(edit.as_str().unwrap().contains("ply reply read"));
    let all = host.call(&["help", "--all"], None);
    assert!(all.as_str().unwrap().contains("ply reply read"));
    assert!(all.as_str().unwrap().contains("ply ui run session-usage"));
    for args in [vec!["--help", "--search", "edit"], vec!["help", "  "]] {
        assert!(!host.cmd().args(args).output().unwrap().status.success());
    }
    host.db().execute("INSERT INTO events(agent,kind,body,time,data) VALUES(?,'assistant','reply',1,?)",(&agent,json!({"usage":{"model":"astra","input":150,"output":12,"cached":100,"cache_write":0}}).to_string())).unwrap();
    let usage = host.call(&["agent", "usage"], Some(&agent));
    assert_eq!(usage[0]["input"], 150);
    assert_eq!(usage, host.call(&["agent", "usage", &agent], None));
    let poll = || {
        host.request(&json!({"op":"desktop","opened":{},"commands":true}))["ok"]["command"].take()
    };
    assert!(poll().is_null());
    let other = host.root();
    for (args, expected, target, success) in [
        (
            &["ui", "run", "session-usage"][..],
            "Show(SessionUsage)",
            &agent,
            true,
        ),
        (
            &["ui", "run", "--agent", &other, "balance"],
            "Balance",
            &other,
            true,
        ),
        (&["ui", "focus", other.as_str()], "focus", &other, true),
        (&["ui", "close", other.as_str()], "Close", &other, true),
        (&["ui", "run", "--", "help"], "Show(Commands)", &agent, true),
        (&["ui", "run", "promote"], "Detach", &agent, true),
        (&["ui", "run", "Split down"], "Split(false)", &agent, false),
    ] {
        let child = host
            .cmd()
            .env("PLY_AGENT", &agent)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        let request = loop {
            let command = poll();
            if command.is_object() {
                break command;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(request["command"], expected);
        assert_eq!(request["target"], *target);
        assert!(poll().is_null());
        let mut response = json!({"op":"command-result","id":request["id"]});
        if success {
            response["status"] = "dispatched".into()
        } else {
            response["error"] = "not available".into()
        }
        host.request(&response);
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.success(), success);
        if success {
            assert!(String::from_utf8_lossy(&output.stdout).contains("dispatched"));
        } else {
            assert!(String::from_utf8_lossy(&output.stderr).contains("not available"));
        }
    }
}

#[cfg(feature = "plugins")]
#[test]
fn plugin_placements_require_installation_and_a_capable_desktop() {
    let host = Host::new("plugin-placement");
    let parent = host.root();
    let target = host.root();
    assert!(
        !host
            .cmd()
            .args(["ui", "plugin", "demo"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let dir = host.dir.join("plugins");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("demo");
    fs::copy("/bin/true", &path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let args = ["ui", "plugin", "demo", "--key", "demo1"];
    let receipt = host.call(&args, Some(&parent));
    assert_eq!(host.call(&args, Some(&parent)), receipt);
    host.call(
        &["split-window", "-bv", "-t", &target, "--plugin", "demo"],
        Some(&parent),
    );
    let tab = host.call(&["ui", "tab"], Some(&parent));
    let poll = |version| {
        host.request(&json!({"op":"desktop","opened":{},"placement_after":0,"dashboard_version":1,"plugin_version":version}))["ok"]["placements"].take()
    };
    let legacy = poll(0);
    assert_eq!(legacy.as_array().unwrap().len(), 1);
    assert_eq!(legacy[0]["seq"], tab["queued"]);
    let items = poll(1);
    assert_eq!(items.as_array().unwrap().len(), 3);
    assert_eq!(items[0]["data"]["plugin"], "demo");
    assert_eq!(items[0]["data"]["direction"], "right");
    assert_eq!(items[0]["data"]["caller"], parent);
    assert_eq!(items[1]["data"]["caller"], target);
    assert_eq!(items[1]["data"]["direction"], "up");
    // Legacy workspace saves must not discard the skipped opens. After an
    // upgrade, a new bridge can acknowledge just the re-delivered plugins.
    host.call(&["ui", "plugin", "demo", "--down"], Some(&parent));
    let cursor = &tab["queued"];
    host.request(&json!({"op":"workspace","state":"{}","placement_ack":cursor}));
    assert_eq!(poll(0), json!([]));
    let next = host
        .request(&json!({"op":"desktop","opened":{},"placement_after":cursor,"plugin_version":1}))
        ["ok"]["placements"]
        .take();
    assert_eq!(next.as_array().unwrap().len(), 3);
    assert_eq!(next[2]["data"]["direction"], "down");
    for i in 0..2 {
        assert_eq!(next[i]["data"], items[i]["data"]);
    }
    host.request(
        &json!({"op":"workspace","state":"{}","placement_ack":next[2]["seq"],"plugin_version":1}),
    );
    assert_eq!(poll(1), json!([]));
    fs::remove_file(path).unwrap();
    assert_eq!(host.call(&args, Some(&parent)), receipt);
    assert_eq!(poll(1), json!([]));
}

#[cfg(feature = "plugins")]
#[test]
fn plugin_renders_with_cli_and_round_trips_only_explicit_state() {
    let host = Host::new("plugin-render");
    let dir = host.dir.join("plugins");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("counter");
    fs::write(&path, r#"#!/bin/sh
set -eu
cat > request
ply agent list --all > sessions
case "$(cat request)" in
  *'"action":"add"'*) count=1 ;;
  *'"state":1'*) count=1 ;;
  *) count=0 ;;
esac
printf '{"version":1,"title":"Count","root":{"kind":"text","text":"%s","action":"add"},"state":%s}' "$count" "$count"
"#).unwrap();
    let query = json!({"op":"plugin-render","plugin":"counter"});
    assert!(host.request(&query)["error"].is_string());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&path, dir.join("alias")).unwrap();
    for plugin in ["alias", "../plugins/counter", "counter;x", "/bin/true"] {
        assert!(host.request(&json!({"op":"plugin-render","plugin":plugin}))["error"].is_string());
    }
    assert!(!host.dir.join("request").exists());
    let agent = host.root();
    let first = host.request(&query);
    assert_eq!(first["ok"]["view"]["state"], 0, "{first}");
    assert!(host.dir.join("plugin-data/counter/request").exists());
    assert!(!host.dir.join("request").exists());
    assert!(
        fs::read_to_string(host.dir.join("plugin-data/counter/sessions"))
            .unwrap()
            .contains(&agent)
    );
    let mut click = query.clone();
    click["state"] = first["ok"]["view"]["state"].clone();
    click["action"] = "add".into();
    let changed = host.request(&click);
    assert_eq!(changed["ok"]["view"]["root"]["text"], "1");
    assert_eq!(host.request(&query), first);
    let mut refresh = query.clone();
    refresh["state"] = changed["ok"]["view"]["state"].clone();
    refresh["revision"] = changed["ok"]["revision"].clone();
    assert_eq!(host.request(&refresh), json!({"ok":null}));
    refresh["state"] = "x".repeat(65537).into();
    assert!(host.request(&refresh)["error"].is_string());
    for (body, problem) in [
        (
            "echo '{\"error\":\"snapshot not ready\"}'",
            "snapshot not ready",
        ),
        ("head -c 1048577 /dev/zero", "1 MiB"),
        (
            "echo '{\"version\":2,\"title\":\"Other\",\"root\":{\"kind\":\"row\"}}'",
            "version 1",
        ),
    ] {
        fs::write(&path, format!("#!/bin/sh\ncat >/dev/null\n{body}\n")).unwrap();
        let reply = host.request(&query);
        assert!(
            reply["error"].as_str().unwrap().contains(problem),
            "{reply}"
        );
    }
    assert_eq!(host.call(&["agent", "show", &agent], None)["state"], "idle");
}

#[test]
fn a_full_page_of_unsupported_plugins_does_not_hide_ordinary_placements() {
    let host = Host::new("plugin-backlog");
    let db = host.db();
    db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<64) INSERT INTO placements(data) SELECT json_object('plugin','demo') FROM n", []).unwrap();
    let pane = host.call(&["split-window"], None);
    let poll = host.request(&json!({"op":"desktop","opened":{},"placement_after":0}));
    let placements = &poll["ok"]["placements"];
    assert_eq!(placements.as_array().unwrap().len(), 1);
    assert_eq!(placements[0]["seq"], pane["queued"]);
}

#[cfg(not(feature = "plugins"))]
#[test]
fn core_build_cannot_open_or_run_installed_plugins() {
    let host = Host::new("plugins-off");
    let dir = host.dir.join("plugins");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("demo");
    fs::write(&path, "#!/bin/sh\ntouch \"$PLY_HOME/ran\"\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        !host
            .call(&["help"], None)
            .as_str()
            .unwrap()
            .contains("plugin")
    );
    for args in [
        &["ui", "plugin", "demo"][..],
        &["split-window", "--plugin", "demo"],
    ] {
        assert!(!host.cmd().args(args).output().unwrap().status.success());
    }
    let reply = host.request(&json!({"op":"plugin-render","plugin":"demo"}));
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("unknown operation")
    );
    assert!(!host.dir.join("ran").exists());
    assert!(!host.dir.join("plugin-data").exists());
}

#[cfg(feature = "plugins")]
#[test]
fn blocked_plugin_does_not_hold_up_chat_or_workspace_writes() {
    let host = Host::new("plugin-blocked");
    let dir = host.dir.join("plugins");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("slow");
    fs::write(
        &path,
        r#"#!/bin/sh
cat >/dev/null
touch ready
while ! test -f release; do sleep .02; done
echo '{"error":"local failure"}'
"#,
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    std::thread::scope(|scope| {
        let render = scope.spawn(|| host.request(&json!({"op":"plugin-render","plugin":"slow"})));
        host.wait_for_file("plugin-data/slow/ready");
        let agent = host.root();
        assert_eq!(host.call(&["agent", "show", &agent], None)["state"], "idle");
        let save = host.request(&json!({"op":"workspace", "state":"{}"}));
        assert_eq!(save["ok"], true);
        fs::write(host.dir.join("plugin-data/slow/release"), "").unwrap();
        assert_eq!(render.join().unwrap()["error"], "local failure");
    });
}

#[test]
fn idle_subagents_close_individually_without_losing_work_or_history() {
    let mut h = Host::new("idle-children");
    let root = h.root();
    let spawn = |parent: &str| {
        h.call(
            &["agent", "spawn", "-m", "astra", "-e", "high"],
            Some(parent),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let stale = spawn(&root);
    let visible = spawn(&stale);
    let scheduled = spawn(&root);
    let owner = spawn(&root);
    let recent = spawn(&root);
    let working = spawn(&root);
    let held = spawn(&root);
    assert_eq!(
        h.request(&json!({"op":"agent-panes","opened":[visible]})),
        json!({"ok":true})
    );
    h.call(
        &[
            "schedule",
            "add",
            "--cron",
            "0 0 1 1 *",
            "--agent",
            &scheduled,
            "annual",
        ],
        Some(&owner),
    );
    let job = h.call(&["job", "run", "sleep 60"], Some(&working));
    let job = job["id"].as_str().unwrap();
    h.crash();
    let db = h.db();
    db.execute(
        "INSERT INTO events(agent,kind,body,time) VALUES(?,'user','old request',1)",
        [&stale],
    )
    .unwrap();
    db.execute(
        "INSERT INTO events(agent,kind,body,time) VALUES(?,'user','on hold',1)",
        [&held],
    )
    .unwrap();
    db.execute(
        "INSERT INTO inbox(seq,agent,mode,state) VALUES(last_insert_rowid(),?,'queue','held')",
        [&held],
    )
    .unwrap();
    db.execute("UPDATE agents SET updated=unixepoch('now')*1000-CASE WHEN id=? THEN 10740000 ELSE 10800000 END",[&recent]).unwrap();
    h.start();
    let until = Instant::now() + Duration::from_secs(5);
    while h.call(&["agent", "show", &stale], None)["state"] != "killed" {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    for id in [
        &root, &visible, &scheduled, &owner, &recent, &working, &held,
    ] {
        assert_eq!(
            h.call(&["agent", "show", id], None)["state"],
            "idle",
            "{id}"
        );
    }
    assert_eq!(h.call(&["job", "status", job], None)["state"], "running");
    h.call(&["job", "stop", job], None);
    h.call(&["agent", "resume", &stale], None);
    assert_eq!(
        h.call(&["agent", "logs", &stale], None)[0]["body"],
        "old request"
    );
}

#[test]
fn independent_schedule_runs_without_desktop_placement() {
    let host = Host::new("headless-schedule");
    assert_eq!(
        host.request(&json!({"op":"agent-panes","opened":[]})),
        json!({"ok":true})
    );
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
case "$*" in */v1/pi/stream*) ;; *) exit 1 ;; esac
grep -q 'scheduled lookup' || exit 1
touch "$PLY_HOME/lookup"
echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(
        &[
            "schedule",
            "add",
            "--at",
            "1",
            "-m",
            "astra",
            "-e",
            "high",
            "scheduled lookup",
        ],
        None,
    );
    host.wait_for_file("lookup");
    assert!(
        !host
            .db()
            .prepare("SELECT 1 FROM placements")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn pane_lifetime_is_durable_and_only_the_root_owns_the_tree() {
    let mut h = Host::new("pane-life");
    let root = h.root();
    let other = h.root();
    let spawn = ["agent", "spawn", "-m", "astra", "-e", "high"];
    let child = h.call(&spawn, Some(&root));
    let child = child["id"].as_str().unwrap();
    let grand = h.call(&spawn, Some(child));
    let grand = grand["id"].as_str().unwrap();
    let sync = |h: &Host, ids: &[&str]| {
        assert_eq!(
            h.request(&json!({"op":"agent-panes","opened":ids})),
            json!({"ok":true})
        );
    };
    sync(&h, &[&root, child, grand, &other]);
    let term = h.call(&["job", "pty", "--no-wake", "cat"], Some(grand));
    let term = term["id"].as_str().unwrap();
    let deadline = |h: &Host| {
        h.db()
            .query_row("SELECT min(deadline) FROM agent_panes", [], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .unwrap()
    };
    sync(&h, &[&root, grand, &other]);
    assert_eq!(deadline(&h), None);
    sync(&h, &[grand, &other]);
    let due = deadline(&h).unwrap();
    sync(&h, &[grand, &other]);
    assert_eq!(deadline(&h), Some(due));
    sync(&h, &[&root, grand, &other]);
    assert_eq!(deadline(&h), None);
    assert_eq!(h.call(&["job", "status", term], None)["state"], "running");
    sync(&h, &[grand, &other]);
    h.crash();
    h.db()
        .execute("UPDATE agent_panes SET deadline=0 WHERE agent=?", [&root])
        .unwrap();
    h.start();
    let until = Instant::now() + Duration::from_secs(5);
    while h.call(&["agent", "show", &root], None)["state"] != "killed" {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    for id in [child, grand] {
        assert_eq!(h.call(&["agent", "show", id], None)["state"], "killed");
    }
    assert_eq!(h.call(&["job", "status", term], None)["state"], "stopped");
    assert_eq!(h.call(&["agent", "show", &other], None)["state"], "idle");
}

#[test]
fn killed_tree_reports_the_cause_to_its_live_creator_only() {
    let h = Host::new("kill-report");
    let creator = h.root();
    let bystander = h.root();
    let spawn = |owner: &str, extra: &[&str]| {
        let mut args = vec!["agent", "spawn", "-m", "astra", "-e", "high"];
        args.extend(extra);
        h.call(&args, Some(owner))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let sync = |ids: &[&str]| {
        let reply = h.request(&json!({"op":"agent-panes","opened":ids}));
        assert_eq!(reply, json!({"ok":true}));
    };
    let close = |id: &str| {
        let due = "UPDATE agent_panes SET deadline=0 WHERE agent=? AND deadline IS NOT NULL";
        assert_eq!(h.db().execute(due, [id]).unwrap(), 1);
        let until = Instant::now() + Duration::from_secs(5);
        while h.call(&["agent", "show", id], None)["state"] != "killed" {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let events = |id: &str, kind: &str| -> Vec<Value> {
        let log = h.call(&["agent", "logs", id], None);
        let log = log.as_array().unwrap().iter();
        log.filter(|e| e["kind"] == kind).cloned().collect()
    };

    // Theo closes a pane-owned root that another live agent created.
    let tree = spawn(&creator, &["--root"]);
    let helper = spawn(&tree, &[]);
    let leaf = spawn(&helper, &[]);
    let gone = spawn(&tree, &[]);
    h.call(&["agent", "kill", &gone], Some(&tree));
    assert!(
        events(&tree, "user").is_empty(),
        "the killer needs no notice"
    );
    sync(&[&creator, &bystander, &tree]);
    sync(&[&creator, &bystander]);
    close(&tree);
    let told = events(&creator, "user");
    assert_eq!(told.len(), 1, "{told:?}");
    let body = told[0]["body"].as_str().unwrap();
    assert!(
        body.contains(&tree) && body.contains("with 2 helpers"),
        "{body}"
    );
    assert!(body.contains("desktop tab was closed"), "{body}");
    assert!(events(&bystander, "user").is_empty());
    for id in [&tree, &helper, &leaf] {
        let cause = events(id, "killed");
        assert_eq!(cause.len(), 1);
        assert!(cause[0]["body"].as_str().unwrap().contains("desktop tab"));
    }
    let cause = events(&gone, "killed");
    assert_eq!(cause.len(), 1, "an earlier cause must survive");
    assert!(cause[0]["body"].as_str().unwrap().contains(&tree));

    // A peer cannot reopen it, and must not be told that it did.
    let resume = json!({"op":"resume","args":[tree],"caller":creator});
    let error = h.request(&resume)["error"].take();
    assert!(error.as_str().unwrap().contains("Cannot resume"), "{error}");
    assert_eq!(h.call(&["agent", "show", &tree], None)["state"], "killed");
    assert_eq!(h.call(&["agent", "resume", &tree], None)["id"], tree);

    // Roots that never had a pane stay under their creator's control.
    let hidden = spawn(&creator, &["--root"]);
    h.call(&["agent", "kill", &hidden], None);
    let told = events(&creator, "user");
    assert_eq!(told.len(), 2);
    assert!(
        told[1]["body"]
            .as_str()
            .unwrap()
            .contains("the user killed it")
    );
    h.call(&["agent", "resume", &hidden], Some(&creator));
    h.call(&["agent", "send", &hidden, "again"], Some(&creator));

    // Reporting must not reopen a creator whose own pane is closed.
    let orphan = spawn(&bystander, &["--root"]);
    sync(&[&creator, &bystander, &orphan]);
    sync(&[&creator]);
    close(&orphan);
    assert!(events(&bystander, "user").is_empty());
}

#[test]
fn killing_a_running_subagent_reports_once_to_its_parent() {
    let h = Host::new("kill-running");
    let curl = h.dir.join("curl");
    fs::write(
        &curl,
        "#!/bin/sh\ncat >/dev/null\ntouch \"$PLY_HOME/busy\"\nexec sleep 60\n",
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let parent = h.root();
    let spawn = ["agent", "spawn", "-m", "astra", "-e", "high", "work"];
    let child = h.call(&spawn, Some(&parent));
    let child = child["id"].as_str().unwrap();
    h.wait_for_file("busy");
    h.call(&["agent", "kill", child], None);
    let until = Instant::now() + Duration::from_secs(5);
    let ended = "SELECT 1 FROM events WHERE agent=? AND kind='end'";
    while !h.db().prepare(ended).unwrap().exists([child]).unwrap() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    let log = h.call(&["agent", "logs", &parent], None);
    let told: Vec<_> = log
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "user")
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0]["body"]
            .as_str()
            .unwrap()
            .contains("1 mid-turn: the user killed it")
    );
}

#[test]
fn promoted_subtree_follows_its_own_pane_instead_of_the_old_root() {
    let h = Host::new("promote");
    let root = h.root();
    let spawn = ["agent", "spawn", "-m", "astra", "-e", "high"];
    let child = h.call(&spawn, Some(&root));
    let child = child["id"].as_str().unwrap();
    let grand = h.call(&spawn, Some(child));
    let grand = grand["id"].as_str().unwrap();
    let sync = |ids: &[&str]| {
        assert_eq!(
            h.request(&json!({"op":"agent-panes","opened":ids}))["ok"],
            true
        );
    };
    let expire = |id: &str| {
        // Fast-forward only a countdown that the desktop close actually started.
        assert_eq!(
            h.db()
                .execute(
                    "UPDATE agent_panes SET deadline=0 WHERE agent=? AND deadline IS NOT NULL",
                    [id]
                )
                .unwrap(),
            1
        );
        let until = Instant::now() + Duration::from_secs(5);
        while h.call(&["agent", "show", id], None)["state"] != "killed" {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    sync(&[&root, child]);
    let job = h.call(&["job", "run", "sleep 60"], Some(grand));
    let job = job["id"].as_str().unwrap();
    assert_eq!(h.call(&["agent", "promote", child], None)["id"], child);
    let promoted = h.call(&["agent", "show", child], None);
    assert!(promoted["parent"].is_null());
    assert_eq!(promoted["creator"], root);
    assert_eq!(promoted["children"][0]["id"], grand);
    assert_eq!(
        h.call(&["agent", "tree", &root], None)
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let desktop = h.request(&json!({"op":"desktop","opened":{},"placement_after":0}));
    assert_eq!(desktop["ok"]["placements"], json!([]));

    sync(&[child]);
    expire(&root);
    assert_eq!(h.call(&["agent", "show", child], None)["state"], "idle");
    assert_eq!(h.call(&["job", "status", job], None)["state"], "running");

    sync(&[]);
    expire(child);
    assert_eq!(h.call(&["agent", "show", grand], None)["state"], "killed");
    assert_eq!(h.call(&["job", "status", job], None)["state"], "stopped");
}

#[test]
fn cli_roots_run_without_opening_a_tab_until_placed() {
    let h = Host::new("background-roots");
    let caller = h.root();
    let sync = |ids: &[&str]| {
        assert_eq!(
            h.request(&json!({"op":"agent-panes","opened":ids}))["ok"],
            true
        );
    };
    sync(&[&caller]);
    let curl = h.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
cat >/dev/null
printf '%s\n' 'data: {"type":"done","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"<reply>\ndone\n</reply>\n<stop/>"}]}}'
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let raw = h.call(&["rpc", &json!({"op":"spawn","key":"hidden-rpc","cwd":h.dir,"args":["-m","astra","-e","high","--","review"]}).to_string()], None);
    let id = raw["id"].as_str().unwrap();
    assert_eq!(h.call(&["agent", "wait", id], None)["state"], "idle");
    assert_eq!(
        h.request(&json!({"op":"desktop","opened":{},"placement_after":0}))["ok"]["placements"],
        json!([])
    );
    for (owner, flag) in [
        (None, "--"),
        (Some(caller.as_str()), "--root"),
        (None, "--root"),
    ] {
        let root = h.call(
            &["agent", "spawn", "-m", "sol", "-e", "medium", flag, "go"],
            owner,
        );
        let id = root["id"].as_str().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let poll = h.request(&json!({"op":"desktop","opened":{},"placement_after":0}));
            assert_eq!(poll["ok"]["placements"], json!([]));
            let logs = h.call(&["agent", "logs", id], None);
            if logs.as_array().unwrap().iter().any(|e| e["kind"] == "end") {
                break;
            }
            assert!(Instant::now() < until, "hidden root did not finish: {logs}");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(h.call(&["agent", "wait", id], None)["state"], "idle");
        if let Some(creator) = owner {
            h.call(&["agent", "send", id, "again"], Some(creator));
            assert_eq!(h.call(&["agent", "wait", id], None)["state"], "idle");
        }
        let job = h.call(&["job", "run", "--no-wake", "true"], Some(id));
        assert_eq!(
            h.call(&["job", "wait", job["id"].as_str().unwrap()], None)["code"],
            0
        );
        sync(&[&caller, id]);
        sync(&[&caller]);
        assert!(
            h.db()
                .prepare("SELECT 1 FROM agent_panes WHERE agent=? AND deadline IS NOT NULL")
                .unwrap()
                .exists([id])
                .unwrap()
        );
    }
}

#[test]
fn explicit_pane_root_waits_for_placement_but_child_runs_and_kill_stops_its_shell() {
    let h = Host::new("pane-start");
    let root = h.call(&["agent", "spawn", "--pane"], None)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let child = h.call(
        &["agent", "spawn", "-m", "astra", "-e", "high"],
        Some(&root),
    );
    let child = child["id"].as_str().unwrap();
    let curl = h.dir.join("curl");
    fs::write(&curl,r#"#!/bin/sh
cat >/dev/null
echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"one","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo $$ > $PLY_AGENT; exec sleep 60","timeout":60}]}}]}}'
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        h.request(&json!({"op":"agent-panes","opened":[]}))["ok"],
        true
    );
    h.call(&["agent", "send", &root, "go"], None);
    h.call(&["agent", "send", child, "go"], None);
    h.wait_for_file(child);
    assert_eq!(h.call(&["agent", "show", &root], None)["state"], "idle");
    let placements = h.request(&json!({"op":"desktop","opened":{},"placement_after":0}));
    assert_eq!(
        placements["ok"]["placements"][0]["data"]["agents"],
        json!([root])
    );
    assert_eq!(
        h.request(&json!({"op":"agent-panes","opened":[root]}))["ok"],
        true
    );
    h.wait_for_file(&root);
    h.call(&["agent", "kill", &root], None);
    for id in [root.as_str(), child] {
        assert_eq!(h.call(&["agent", "wait", id], None)["state"], "killed");
        let pid = fs::read_to_string(h.dir.join(id)).unwrap();
        assert!(!PathBuf::from(format!("/proc/{}", pid.trim())).exists());
    }
}

#[cfg(all(feature = "plugins", target_os = "linux"))]
#[test]
fn plugin_crash_memory_limit_and_bad_output_leave_host_alive() {
    let host = Host::new("plugin-failure");
    let dir = host.dir.join("plugins");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("broken");
    let render = |body: &str| {
        fs::write(&path, format!("#!/bin/sh\ncat >/dev/null\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        host.request(&json!({"op":"plugin-render","plugin":"broken"}))
    };
    let agent = host.root();
    for (body, expected) in [
        ("kill -ABRT $$", "plugin exited"),
        (
            r#"python3 -c 'import mmap; mmap.mmap(-1, 512*1024*1024)'"#,
            "plugin exited",
        ),
        (
            r#"python3 -c 'import json; print(json.dumps(dict(version=1,title="x",root=dict(kind="row",children=[dict(kind="text")]*300))))'"#,
            "256 elements",
        ),
        (
            r#"python3 -c 'print("["*100 + "0" + "]"*100)'"#,
            "complexity",
        ),
    ] {
        let reply = render(body);
        assert!(
            reply["error"].as_str().unwrap().contains(expected),
            "{reply}"
        );
        assert_eq!(host.call(&["agent", "show", &agent], None)["state"], "idle");
    }
    let ok = render(r#"echo '{"version":1,"title":"OK","root":{"kind":"text"}}'"#);
    assert_eq!(ok["ok"]["view"]["title"], "OK");
}

#[test]
fn desktop_preferences_migrate_once_and_survive_restarts_and_stale_clients() {
    let mut host = Host::new("preferences");
    let hello = json!({"op":"hello","preferences":true});
    let projects = json!({"/repo":{"name":"Code","icon":"C"}});
    let state = json!({"projects":projects}).to_string();
    host.request(&json!({"op":"workspace","state":state}));
    assert!(
        host.request(&json!({"op":"hello"}))["ok"]
            .get("preferences")
            .is_none()
    );
    let initial = host.request(&hello);
    assert_eq!(initial["ok"]["preferences"]["projects"], projects);
    assert_eq!(initial["ok"]["preferences"]["saved"], Value::Null);
    let seed = json!({"model":"astra","effort":"high","folder":"/repo","font":18,"spacing":165,
        "metrics":true,"reopen":false,"shortcuts":{"New":"ctrl-b b"},"projects":projects,
        "filters":{"Work":"repo"},"status_bar":{"spend":false}});
    assert_eq!(
        host.request(&json!({"op":"desktop-preferences","seed":seed,"changes":{}}))["ok"],
        seed
    );
    host.crash();
    host.start();
    assert_eq!(host.request(&hello)["ok"]["preferences"]["saved"], seed);
    let edit = host.request(&json!({"op":"desktop-preferences","seed":{"shortcuts":{}},
        "changes":{"shortcuts":{"Fork":"f9"},"projects":{"/two":{"name":"Other","icon":""}}}}));
    assert_eq!(
        edit["ok"]["shortcuts"],
        json!({"New":"ctrl-b b","Fork":"f9"})
    );
    assert_eq!(edit["ok"]["projects"]["/repo"], projects["/repo"]);
    let reset = host.request(&json!({"op":"desktop-preferences","changes":{
        "shortcuts":{"New":null},"projects":{"/repo":null},"filters":{"Work":null},"font":22}}));
    assert_eq!(reset["ok"]["shortcuts"], json!({"Fork":"f9"}));
    assert_eq!(reset["ok"]["filters"], json!({}));
    assert_eq!(reset["ok"]["font"], 22);
    assert_eq!(
        reset["ok"]["projects"],
        json!({"/two":{"name":"Other","icon":""}})
    );
    for invalid in [
        json!({"chat_visibility":{"b":"unknown"}}),
        json!({"font":0}),
        json!({"shortcuts":{"New":"a b c"}}),
        json!({"projects":{"relative":{"name":"bad","icon":""}}}),
        json!({"extensions":{"x":"x".repeat(65536)}}),
    ] {
        assert!(
            host.request(&json!({"op":"desktop-preferences","changes":invalid}))["error"]
                .is_string()
        );
    }
    assert_eq!(
        host.request(&hello)["ok"]["preferences"]["saved"],
        reset["ok"]
    );
    assert_eq!(initial["ok"]["preferences"]["chat_visibility_patch"], true);
    for (patch, expected) in [
        (json!({"a":"Quiet"}), json!({"a":"Quiet"})),
        (json!({"b":"Answers"}), json!({"a":"Quiet","b":"Answers"})),
        (json!({"a":null}), json!({"b":"Answers"})),
    ] {
        let edited =
            host.request(&json!({"op":"desktop-preferences","changes":{"chat_visibility":patch}}));
        assert_eq!(edited["ok"]["chat_visibility"], expected);
    }
}

#[test]
fn clipped_job_receipt_preserves_handle_and_tails_read_last_lines_or_events() {
    let h = Host::new("log-tail");
    let command = format!("printf 'skip\\n{}\\nlast'", "é".repeat(5000));
    let out = h.cmd().args(["job", "run", &command]).output().unwrap();
    let job: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = job["id"].as_str().unwrap();
    assert!(std::str::from_utf8(&out.stdout[..41]).unwrap().contains(id));
    assert_eq!(job["command"], command);
    assert_eq!(h.call(&["job", "wait", id], None)["code"], 0);
    let tail = |n: &str| {
        String::from_utf8(
            h.cmd()
                .args(["job", "logs", id, "--tail", n])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
    };
    assert_eq!(tail("1"), "last\n");
    assert_eq!(tail("2"), format!("{}\nlast\n", "é".repeat(5000)));
    assert_eq!(tail("0").trim(), "");
    let agent = h.root();
    let db = h.db();
    for i in 1..=4 {
        db.execute(
            "INSERT INTO events(agent,kind,body,time) VALUES(?,'assistant',?,?)",
            (&agent, i.to_string(), i),
        )
        .unwrap();
    }
    let log = h.call(
        &["agent", "logs", &agent, "--after", "0", "--tail", "2"],
        None,
    );
    assert_eq!(
        log.as_array()
            .unwrap()
            .iter()
            .map(|e| e["body"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["3", "4"]
    );
}

#[test]
fn job_help_never_launches_work_or_steals_the_childs_arguments() {
    let host = Host::new("job-help");
    let usage = host.call(&["job", "run", "--help"], None);
    assert!(usage.as_str().unwrap().contains("--no-wake"));
    assert_eq!(
        usage,
        host.call(&["job", "run", "--cwd", "/tmp", "--help"], None)
    );
    assert_eq!(host.call(&["job", "list"], None), json!([]));
    let job = host.call(
        &[
            "job",
            "run",
            "--no-wake",
            "sh",
            "-c",
            "echo child:$1",
            "sh",
            "--help",
        ],
        None,
    );
    let id = job["id"].as_str().unwrap();
    assert_eq!(host.call(&["job", "wait", id], None)["code"], 0);
    assert_eq!(
        host.call(&["job", "logs", id], None)
            .as_str()
            .unwrap()
            .trim(),
        "child:--help"
    );
}

#[test]
fn mcp_discovery_and_search_use_one_connection_but_keep_explicit_routes() {
    let host = Host::new("mcp");
    let ply = host.dir.join(".config/ply");
    fs::create_dir_all(&ply).unwrap();
    fs::write(
        host.dir.join("server.py"),
        r#"import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if 'id' not in msg: continue
    if msg['method'] == 'initialize':
        result = {'protocolVersion':'2025-03-26','capabilities':{'tools':{}}}
    elif msg['method'] == 'tools/call':
        with open('calls','a') as f: print(msg['params']['name'], file=f)
        result = {'content':[{'type':'text','text':json.dumps(msg['params']['arguments'])}]}
    else:
        result = {'tools':[{'name':sys.argv[1],'inputSchema':{'type':'object'}}]}
    print(json.dumps({'jsonrpc':'2.0','id':msg['id'],'result':result}), flush=True)
"#,
    )
    .unwrap();
    let server = |tool: &str| json!({"command":"python3","args":["server.py",tool]});
    fs::write(
        ply.join("mcp.json"),
        json!({"mcpServers":{
            "db":server("primary"), "db-1":server("separate")
        }})
        .to_string(),
    )
    .unwrap();
    fs::write(
        host.dir.join(".claude.json"),
        json!({"mcpServers":{
            "db":server("secondary"), "db-1":server("separate"),
            "hub":{"command":"/usr/local/bin/ply-mcp"}
        }})
        .to_string(),
    )
    .unwrap();

    assert_eq!(
        host.request(&json!({"op":"services"}))["ok"],
        json!([
            {"name":"db","source":"Ply"}, {"name":"db-1","source":"Ply, Claude Code"}
        ])
    );
    let list = host.call(&["mcp", "list"], None);
    assert!(!list.as_str().unwrap().contains("db-2"));
    let search = host.call(&["mcp", "search", "db"], None);
    let hits = search.as_str().unwrap();
    assert!(
        hits.contains("db primary") && hits.contains("db-1 separate"),
        "{hits}"
    );
    assert!(!hits.contains("db-2"), "{hits}");
    let all = host.call(&["mcp", "list", "--all"], None);
    assert!(
        all.as_str()
            .unwrap()
            .contains("db-2 — Claude Code (alternate)")
    );
    let other = host.call(&["mcp", "tools", "db-2"], None);
    assert!(other.as_str().unwrap().contains("secondary"));
    let schema = host.call(&["mcp", "describe", "db", "primary"], None);
    assert!(schema.as_str().unwrap().contains("Arguments"));
    for args in [
        vec!["db", "primary"],
        vec!["call", "db"],
        vec!["call", "db", "primary", "[]"],
        vec!["tools", "db", "primary"],
    ] {
        assert!(
            !host
                .cmd()
                .arg("mcp")
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert!(!host.dir.join("calls").exists());
    assert_eq!(
        host.call(&["mcp", "call", "db", "primary"], None),
        json!({})
    );
    assert_eq!(
        host.call(&["mcp", "call", "db", "primary", r#"{"value":7}"#], None),
        json!({"value":7})
    );
    assert_eq!(
        fs::read_to_string(host.dir.join("calls")).unwrap(),
        "primary\nprimary\n"
    );
}

#[test]
fn instruction_changes_preserve_the_cached_prefix_and_survive_restart() {
    let mut host = Host::new("prompt-diff");
    let curl = host.dir.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
set -eu
cat > "$PLY_HOME/request.json"
printf '%s\n' 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\nok\n</reply>\n<stop/>"}],"stopReason":"stop"}}'
"#,
    )
    .unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let file = host.dir.join("AGENTS.md");
    let stable = "Keep the whole document out of the follow-up message.\n".repeat(50);
    fs::write(&file, format!("{stable}Use north.\n")).unwrap();
    let agent = host.root();
    let turn = |host: &Host, prompt: &str| {
        host.call(&["agent", "send", &agent, prompt], None);
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
        let body = fs::read(host.dir.join("request.json")).unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()["context"].take()
    };
    let first = turn(&host, "first");
    let system = first["systemPrompt"][0].as_str().unwrap();
    assert!(system.contains("Use north."));
    let builtin = system
        .lines()
        .find(|line| line.contains("<reply>"))
        .unwrap();
    let old = "Publish answers using the earlier protocol.";
    let original = system
        .replacen(builtin, old, 1)
        .replace("ply file inspect IMAGE", "inspect IMAGE");
    host.db()
        .execute(
            "UPDATE agent_prompts SET header=replace(replace(header,?1,?2),'ply file inspect IMAGE','inspect IMAGE') WHERE agent=?3",
            (builtin, old, &agent),
        )
        .unwrap();
    fs::write(&file, format!("{stable}Use south instead.\n")).unwrap();
    let second = turn(&host, "second");
    assert_eq!(second["systemPrompt"][0], original);
    assert_eq!(second["messages"][0], first["messages"][0]);
    let change = second["messages"].as_array().unwrap().last().unwrap()["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(change.contains(&format!("-{old}")));
    assert!(change.contains(&format!("+{builtin}")));
    assert!(change.contains("+Read pixels privately: ply file inspect IMAGE"));
    let messages = second["messages"].to_string();
    assert!(
        messages.contains("AGENTS.md")
            && messages.contains("Use north.")
            && messages.contains("Use south instead.")
    );
    assert!(messages.matches("Keep the whole document").count() < 5);
    host.crash();
    host.start();
    let third = turn(&host, "third");
    assert_eq!(third["systemPrompt"][0], original);
    assert_eq!(third["messages"].to_string().matches(old).count(), 1);
    let prefix = second["messages"].as_array().unwrap();
    assert!(third["messages"].as_array().unwrap().starts_with(prefix));
    assert_eq!(
        third["messages"]
            .to_string()
            .matches("Use south instead.")
            .count(),
        1
    );
    fs::remove_file(file).unwrap();
    let fourth = turn(&host, "fourth");
    let tail =
        &fourth["messages"].as_array().unwrap()[third["messages"].as_array().unwrap().len()..];
    assert!(serde_json::to_string(tail).unwrap().contains("AGENTS.md"));
    let chat = host.request(&json!({"op":"transcript","agent":agent}));
    assert!(
        !chat["ok"]["events"]
            .to_string()
            .contains("Use south instead.")
    );
}

#[test]
fn workspace_changes_append_and_restore_live_obligations_once() {
    let host = Host::new("workspace-restoration");
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
cat > "$PLY_HOME/request"
echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let agent = host.root();
    let peer = host.root();
    let ask = |text, sender: Option<&str>| {
        host.call(&["agent", "send", &agent, text], sender);
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
        serde_json::from_slice::<Value>(&fs::read(host.dir.join("request")).unwrap()).unwrap()["context"].take()
    };
    let first = ask("initial", None);
    let db = host.db();
    let dir = host.dir.join("next project");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join(".git")).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    host.call(&["agent", "cwd", "next project"], Some(&agent));
    db.execute(
        "UPDATE agents SET cwd=?,state='running',title='OTHER WRITER' WHERE id=?",
        (dir.join("src").to_str(), &peer),
    )
    .unwrap();
    let next = ask("where?", None);
    assert_eq!(next["systemPrompt"], first["systemPrompt"]);
    assert!(
        next["messages"]
            .as_array()
            .unwrap()
            .starts_with(first["messages"].as_array().unwrap())
    );
    let body = next["messages"].to_string();
    assert!(
        body.contains("next project")
            && body.contains("OTHER WRITER")
            && body.contains("shared files")
    );
    host.call(
        &["agent", "status", "--attention", "Approve JUNIPER?"],
        Some(&agent),
    );
    let status = host.call(&["agent", "status"], Some(&agent));
    assert_eq!(status["status"], "Approve JUNIPER?");
    assert_eq!(status["attention"], true);
    assert_eq!(
        host.call(&["agent", "status", "--agent", &agent], None),
        status
    );
    db.execute("INSERT INTO jobs(id,owner,command,cwd,pty,detached,state,created) VALUES('build-watch',?,'true','/',0,1,'running',1)",[&agent]).unwrap();
    let stale: i64 = db
        .query_row(
            "SELECT seq FROM events WHERE agent=? AND body='initial'",
            [&agent],
            |r| r.get(0),
        )
        .unwrap();
    host.call(&["context", "drop", &stale.to_string()], Some(&agent));
    let restored = ask("report", Some(&peer));
    let reminder = restored["messages"].to_string();
    assert_eq!(
        reminder.matches("Open decision: Approve JUNIPER?").count(),
        1
    );
    assert_eq!(
        reminder
            .matches("Running job build-watch (no wake)")
            .count(),
        1
    );
    let again = ask("resume", None);
    assert_eq!(
        again["messages"]
            .to_string()
            .matches("Approve JUNIPER?")
            .count(),
        1
    );
}

#[test]
fn idle_cleanup_finishes_on_the_edit_and_yields_to_new_work() {
    let host = Host::new("idle-cleanup");
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
# Parent completion notices are separate turns, not child cleanup calls.
input=$(cat)
case "$input" in
  *'finished: idle.'*)
    echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
    exit ;;
esac
printf '%s' "$input" > request
echo request >> calls
if grep -q 'Private idle cleanup' request; then
    grep -q '50,000' request
    if test -f block; then
        touch started
        exec sleep 30
    fi
    printf 'data: {"type":"done","message":{"content":[{"type":"toolCall","id":"trim","name":"shell","arguments":{"commands":[{"command":"ply context replace %s retained","timeout":5,"limit":null}],"parallel":false}}],"usage":{"input":200,"cacheRead":189800,"cacheWrite":0,"output":100}}}\n' "$(cat stale)"
    exit
fi
printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"old detail\\n<stop/>"}],"usage":{"input":200,"cacheRead":189800,"cacheWrite":0,"output":100}}}\n'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let db = host.db();
    let parent = host.root();
    let agent = host.call(
        &["agent", "spawn", "-m", "astra", "-e", "high"],
        Some(&parent),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let send = |text: &str| {
        host.call(&["agent", "send", &agent, text], None);
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    };
    send("Preserve JUNIPER.");
    let stale: i64 = db
        .query_row(
            "SELECT seq FROM events WHERE agent=? AND kind='assistant'",
            [&agent],
            |r| r.get(0),
        )
        .unwrap();
    fs::write(host.dir.join("stale"), stale.to_string()).unwrap();
    send("Keep this recent result.");
    host.request(&json!({"op":"agent-panes","opened":[parent]}));
    let due = || {
        assert_eq!(db.execute("UPDATE context_wakes SET due=0 WHERE agent=? AND input=190000 AND expires-due=300000",[&agent]).unwrap(),1)
    };
    due();
    let wait = || {
        let until = Instant::now() + Duration::from_secs(8);
        while db
            .prepare("SELECT 1 FROM context_wakes WHERE agent=?")
            .unwrap()
            .exists([&agent])
            .unwrap()
        {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait();
    let calls = || {
        fs::read_to_string(host.dir.join("calls"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(calls(), 3);
    send("Next real request.");
    let request = fs::read_to_string(host.dir.join("request")).unwrap();
    assert!(
        request.contains("retained")
            && request.contains("JUNIPER")
            && !request.contains("Private idle cleanup")
    );
    assert_eq!(calls(), 4);
    db.execute(
        "UPDATE context_wakes SET expires=0,due=0 WHERE agent=?",
        [&agent],
    )
    .unwrap();
    wait();
    assert_eq!(calls(), 4);
    send("Another real request.");
    fs::write(host.dir.join("block"), "").unwrap();
    due();
    host.wait_for_file("started");
    send("Urgent input.");
    assert!(
        fs::read_to_string(host.dir.join("request"))
            .unwrap()
            .contains("Urgent input.")
    );
    assert_eq!(calls(), 7);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE agent=? AND kind='context'",
            [&agent],
            |r| r.get::<_, usize>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn imported_agent_stop_chunks_are_not_messages() {
    let host = Host::new("imported-stop");
    let agent = host.root();
    let db = host.db();
    for (n, body) in [
        "Result",
        "\n\n<stop/>",
        "`<stop/>`",
        "<stop/>\r\n",
        "<stop/><stop/>",
    ]
    .iter()
    .enumerate()
    {
        db.execute(
            r#"INSERT INTO events(agent,kind,body,time,key,data) VALUES(?,'assistant',?,0,?,'{"sessionUpdate":"agent_message_chunk"}')"#,
            (&agent, body, format!("i:{agent}:{n}")),
        ).unwrap();
    }
    let page = host.request(&json!({"op":"transcript","agent":agent}));
    let rows = page["ok"]["events"].as_array().unwrap();
    let texts: Vec<_> = rows.iter().map(|e| e["body"].as_str().unwrap()).collect();
    assert_eq!(texts, ["Result", "`<stop/>`"]);
}

#[test]
fn model_handoff_keeps_short_context_without_a_private_request() {
    check_model_handoff("short");
}

#[test]
fn model_handoff_preserves_the_prefix_and_delivers_new_work_to_the_destination() {
    check_model_handoff("idle");
}

#[test]
fn running_model_handoff_compacts_after_the_tool_and_resumes_once() {
    check_model_handoff("active");
}

#[test]
fn model_handoff_corrects_a_piped_inspection_without_executing_shell_syntax() {
    check_model_handoff("pipe");
}

#[test]
fn model_handoff_inspects_context_after_the_checkout_disappears() {
    check_model_handoff("removed");
}

#[test]
fn cancelling_active_preparation_keeps_the_original_turn_alive() {
    check_model_handoff("cancel");
}

#[test]
fn switching_now_skips_active_preparation_without_repeating_the_tool() {
    check_model_handoff("instant");
}

#[test]
fn failed_active_preparation_switches_without_trimming() {
    check_model_handoff("failure");
}

#[test]
fn errored_chat_switches_model_immediately_without_preparation() {
    let host = Host::new("model-handoff-errored");
    let agent = host.root();
    let curl = host.dir.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > request
if grep -q 'Private model handoff' request; then
    touch prepared
    exit 7
fi
if grep -q 'anthropic/claude-opus-5-6' request; then
    printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\\nRecovered on opus.\\n</reply>\\n<stop/>"}],"usage":{"input":1000,"cacheRead":0,"cacheWrite":0,"output":20}}}\n'
    exit 0
fi
if test -f fail_next; then
    printf '{"error":"No confirmed Codex plan capacity or permitted credits. Check Usage."}\nply-http:429:0:\n'
    exit 0
fi
printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\\nInitial turn.\\n</reply>\\n<stop/>"}],"usage":{"input":1000,"cacheRead":0,"cacheWrite":0,"output":20}}}\n'
"#,
    )
    .unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    host.call(&["agent", "send", &agent, "First message."], None);
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    fs::write(host.dir.join("fail_next"), "").unwrap();
    host.call(&["agent", "send", &agent, "Second message."], None);
    assert_eq!(
        host.call(&["agent", "wait", &agent], None)["state"],
        "error"
    );
    let switch = host.call(
        &["agent", "model", &agent, "-m", "opus", "-e", "high"],
        None,
    );
    assert_eq!(switch["model"], "opus", "{switch}");
    assert!(switch["handoff"].is_null(), "{switch}");
    assert!(!host.dir.join("prepared").exists());
    host.call(&["agent", "send", &agent, "Continue."], None);
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let next: Value = serde_json::from_slice(&fs::read(host.dir.join("request")).unwrap()).unwrap();
    assert_eq!(next["modelId"], "anthropic/claude-opus-5-6");
}

#[test]
fn restart_repeats_unfinished_preparation_before_the_destination_runs() {
    check_model_handoff("restart");
}

fn check_model_handoff(mode: &str) {
    let mut host = Host::new(&format!("model-handoff-{mode}"));
    let agent = host.root();
    fs::write(host.dir.join("mode"), mode).unwrap();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > request
if grep -q 'Private model handoff' request; then
    if ! test -f preparing; then
        mv request preparing
        for attempt in $(seq 1 800); do test -f proceed && break; sleep .01; done
        test -f proceed
        if [ "$(cat mode)" = failure ]; then exit 7; fi
        command='ply context list'
        if [ "$(cat mode)" = pipe ]; then command='ply context list --largest 12 | jq .; touch leaked'; fi
        id=inspect
    elif [ "$(cat mode)" = pipe ] && ! test -f corrected; then
        grep -q 'Correct the failed context command' request
        touch corrected
        command='ply context list --largest 12'
        id=inspect2
    else
        grep -q 'obsolete track data' request
        grep -q '"role":"toolResult"' request
        command="ply context drop $(cat stale)"
        id=reduce
    fi
    printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\\nPrivate handoff answer\\n</reply>"},{"type":"toolCall","id":"%s","name":"shell","arguments":{"commands":[{"command":"%s","timeout":5,"limit":null}],"parallel":false}}],"usage":{"input":5000,"cacheRead":195000,"cacheWrite":0,"output":100}}}\n' "$id" "$command"
    exit 0
elif ! test -f first; then
    touch first
    text=$(awk 'BEGIN { for (i=0;i<35000;i++) printf "obsolete track data " }')
elif ! test -f kept; then
    touch kept
    text='Keep this exact build reference: 71f3ad.'
elif ! test -f latest; then
    cp request latest
    if [ "$(cat mode)" != idle ] && [ "$(cat mode)" != restart ]; then
        cached=75000
        if [ "$(cat mode)" = short ]; then cached=74999; fi
        echo 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"operation","name":"shell","arguments":{"parallel":false,"commands":[{"command":"echo once >> effect; while [ ! -f release ]; do sleep .01; done; printf CHECKPOINT","timeout":8}]}}],"usage":{"input":5000,"cacheRead":'"$cached"',"cacheWrite":0,"output":100}}}'
        exit
    fi
    text='Route checked.'
else
    text='Finished.'
fi
printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\\n%s\\n</reply>\\n<stop/>"}],"usage":{"input":5000,"cacheRead":195000,"cacheWrite":0,"output":100}}}\n' "$text"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    for message in ["Preserve all trail names.", "Check the route."] {
        host.call(&["agent", "send", &agent, message], None);
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    }
    host.call(&["agent", "send", &agent, "Check the latest build."], None);
    if matches!(mode, "idle" | "restart") {
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    } else {
        host.wait_for_file("effect");
    }
    let stale: i64 = host
        .db()
        .query_row(
            "SELECT seq FROM events WHERE kind='assistant' AND body LIKE 'obsolete track data%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    fs::write(host.dir.join("stale"), stale.to_string()).unwrap();
    let switch = host.call(
        &["agent", "model", &agent, "-m", "opus", "-e", "high"],
        None,
    );
    assert_eq!(switch["handoff"], "opus", "{switch}");
    if mode == "active" {
        host.call(
            &[
                "agent",
                "send",
                &agent,
                "--steer",
                "Continue with the remaining checks.",
            ],
            None,
        );
    }
    if !matches!(mode, "idle" | "restart") {
        assert!(!host.dir.join("preparing").exists());
        fs::write(host.dir.join("release"), "").unwrap();
    }
    if mode == "short" {
        fs::write(host.dir.join("proceed"), "").unwrap();
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
        assert!(!host.dir.join("preparing").exists());
        let next: Value =
            serde_json::from_slice(&fs::read(host.dir.join("request")).unwrap()).unwrap();
        assert_eq!(next["modelId"], "anthropic/claude-opus-5-6");
        let replay = next["context"]["messages"].to_string();
        assert!(replay.contains("obsolete track data") && replay.contains("CHECKPOINT"));
        return;
    }
    host.wait_for_file("preparing");
    if mode == "removed" {
        host.db()
            .execute(
                "UPDATE agents SET cwd=? WHERE id=?",
                (host.dir.join("deleted-checkout").to_str().unwrap(), &agent),
            )
            .unwrap();
    }
    let directory = host.dir.clone();
    let read = |file: &str| -> Value {
        serde_json::from_slice(&fs::read(directory.join(file)).unwrap()).unwrap()
    };
    let latest = read("latest");
    let prep = read("preparing");
    assert_eq!(prep["modelId"], latest["modelId"]);
    for key in ["systemPrompt", "tools"] {
        assert_eq!(prep["context"][key], latest["context"][key]);
    }
    let prefix = latest["context"]["messages"].as_array().unwrap();
    let preparing = prep["context"]["messages"].as_array().unwrap();
    assert!(preparing.starts_with(prefix));
    assert!(
        !prep
            .to_string()
            .contains("Continue with the remaining checks.")
    );
    assert!(
        preparing
            .last()
            .unwrap()
            .to_string()
            .contains("Private model handoff")
    );
    host.call(
        &[
            "agent",
            "send",
            &agent,
            "--steer",
            "--",
            "Compare the lake trail.",
        ],
        None,
    );
    let skip = matches!(mode, "cancel" | "instant" | "failure");
    if mode == "restart" {
        host.crash();
        fs::rename(host.dir.join("preparing"), host.dir.join("interrupted")).unwrap();
        host.start();
        host.wait_for_file("preparing");
        fs::write(host.dir.join("proceed"), "").unwrap();
    } else if matches!(mode, "cancel" | "instant") {
        let target = if mode == "instant" { "opus" } else { "astra" };
        let result = host.request(&json!({"op":"model","args":[agent,"-m",target,"-e","high"],"instant":true,"handoff_seq":switch["handoff_seq"]}));
        assert_eq!(result["ok"]["model"], target);
    } else {
        fs::write(host.dir.join("proceed"), "").unwrap();
    }
    assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
    let next = read("request");
    if mode == "cancel" {
        assert_eq!(next["modelId"], latest["modelId"]);
    } else {
        assert_eq!(next["modelId"], "anthropic/claude-opus-5-6");
    }
    let replay = next["context"]["messages"].to_string();
    if mode == "removed" {
        let out: String = host.db().query_row("SELECT json_extract(body,'$.results[0].stdout') FROM events WHERE agent=? AND kind='tool' AND json_extract(data,'$.id')='inspect'", [&agent], |r| r.get(0)).unwrap();
        let listing: Vec<Value> = serde_json::from_str(&out).unwrap();
        assert!(
            listing
                .iter()
                .any(|e| e["id"] == stale && e["eligible"] == true)
        );
        assert!(
            listing
                .iter()
                .any(|e| e["origin"] == "human" && e["eligible"] == false)
        );
    }
    if mode == "pipe" {
        assert!(host.dir.join("corrected").exists());
        assert!(!host.dir.join("leaked").exists());
        assert!(!replay.contains("Correct the failed context command"));
    }
    if !matches!(mode, "idle" | "restart") {
        assert_eq!(
            fs::read_to_string(host.dir.join("effect")).unwrap(),
            "once\n"
        );
        assert_eq!(replay.matches("CHECKPOINT").count(), 2);
    }
    for expected in [
        "Preserve all trail names.",
        "71f3ad",
        "Compare the lake trail.",
    ] {
        assert!(replay.contains(expected), "missing {expected}");
    }
    assert_eq!(replay.matches("Compare the lake trail.").count(), 1);
    if mode == "active" {
        assert_eq!(
            replay
                .matches("Continue with the remaining checks.")
                .count(),
            1
        );
    }
    assert!(!replay.contains("Private model handoff"));
    assert_eq!(replay.contains("obsolete track data"), skip);
    if mode == "failure" {
        let page = host.request(&json!({"op":"transcript","agent":agent}));
        assert!(
            page["ok"]["events"]
                .to_string()
                .contains("switched without trimming")
        );
    }
    if skip {
        return;
    }
    let page = host.request(&json!({"op":"transcript","agent":agent}));
    let visible = page["ok"]["events"].to_string();
    assert!(visible.contains("obsolete track data"));
    for page in [
        visible,
        host.request(&json!({"op":"transcript","agent":agent,"windowed":true}))["ok"]["events"]
            .to_string(),
        host.request(&json!({"op":"desktop","opened":{(&agent):0}}))["ok"]["events"][&agent]
            .to_string(),
    ] {
        assert!(page.contains("71f3ad"), "{mode} missing public reply");
        assert!(
            !page.contains("Private handoff answer") && !page.contains("Private model handoff")
        );
        assert!(!page.contains("context list") && !page.contains(&format!("context drop {stale}")));
    }
    let edits: Vec<String> = host
        .db()
        .prepare("SELECT kind FROM events WHERE kind IN ('compaction','context','custom_message')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(edits, ["context"]);
}

#[test]
fn sustained_work_gets_one_earlier_context_suggestion() {
    let h = Host::new("early-context");
    let agent = h.root();
    let curl = h.dir.join("curl");
    fs::write(&curl,r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > request
n=$(wc -l < steps 2>/dev/null || echo 0)
echo yes >> steps
if [ "$n" -lt 12 ]; then
    input=201000
    if [ "$n" = 11 ]; then input=251000; fi
    printf 'data: {"type":"done","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","id":"check%s","name":"shell","arguments":{"parallel":false,"commands":[{"command":"true","timeout":3}]}}],"usage":{"input":%s,"cacheRead":0,"cacheWrite":0,"output":1}}}\n' "$n" "$input"
else
    echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
fi
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(h.dir.join("steps"), "").unwrap();
    h.call(&["agent", "send", &agent, "check"], None);
    assert_eq!(h.call(&["agent", "wait", &agent], None)["state"], "idle");
    let body = fs::read_to_string(h.dir.join("request")).unwrap();
    assert_eq!(body.matches("context_reminder").count(), 1);
    assert!(body.contains("11 consecutive turns"));
    assert!(body.contains("s since delivery"));
}
#[test]
fn model_switch_refreshes_pricing_without_repeating_advice() {
    let host = Host::new("switch-rates");
    let agent = host.root();
    host.db()
        .execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES('preferred_context','350')",
            [],
        )
        .unwrap();
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
cd "$PLY_HOME"
cat > request
if grep -q 'Private model handoff' request; then
    echo checked >> preparations
    echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
    exit
fi
printf 'data: {"type":"done","message":{"content":[{"type":"text","text":"<reply>\\nok\\n</reply>\\n<stop/>"}],"usage":{"input":%s,"cacheRead":0,"cacheWrite":0,"output":1}}}\n' "$(cat input)"
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let step = |tokens: usize| {
        fs::write(host.dir.join("input"), tokens.to_string()).unwrap();
        host.call(&["agent", "send", &agent, "continue"], None);
        assert_eq!(host.call(&["agent", "wait", &agent], None)["state"], "idle");
        let body = fs::read(host.dir.join("request")).unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()["context"].take()
    };
    let first = step(249_999);
    let system = &first["systemPrompt"];
    assert!(
        system[0]
            .as_str()
            .unwrap()
            .contains("openai-codex/gpt-6.3-astra")
    );
    assert!(
        system[0]
            .as_str()
            .unwrap()
            .contains("Above 272000 input tokens")
    );
    assert!(
        system[0]
            .as_str()
            .unwrap()
            .contains("cached reads 2×, output 1.5×")
    );
    for (input, notices) in [
        (250_000, 0),
        (272_000, 1),
        (272_001, 1),
        (315_000, 1),
        (350_000, 1),
        (365_000, 2),
        (400_000, 2),
    ] {
        let turn = step(input);
        assert_eq!(&turn["systemPrompt"], system);
        assert_eq!(
            turn["messages"]
                .to_string()
                .matches("context_reminder")
                .count(),
            notices
        );
    }
    host.call(
        &["agent", "model", &agent, "-m", "opus", "-e", "high"],
        None,
    );
    let flat = step(10_000);
    let header = flat["systemPrompt"][0].as_str().unwrap();
    let transition = "Ply model switch: openai-codex/gpt-6.3-astra → anthropic/claude-opus-5-6";
    assert!(flat["messages"].to_string().contains(transition));
    assert_eq!(
        step(11_000)["messages"]
            .to_string()
            .matches(transition)
            .count(),
        1
    );
    let page = host.request(&json!({"op":"transcript","agent":agent}));
    assert!(!page["ok"]["events"].to_string().contains(transition));
    assert!(header.contains("anthropic/claude-opus-5-6"));
    assert!(!header.contains("272000"));
    host.call(&["agent", "model", &agent, "-m", "sol", "-e", "high"], None);
    let sol = step(10_000);
    assert_eq!(
        fs::read_to_string(host.dir.join("preparations")).unwrap(),
        "checked\n"
    );
    let header = sol["systemPrompt"][0].as_str().unwrap();
    assert!(header.contains("openai-codex/gpt-6.2-sol") && header.contains("272000"));
}

#[test]
fn desktop_instructions_follow_session_scope_and_reject_stale_writes() {
    let h = Host::new("instructions");
    let agent = h.root();
    let dir = h.dir.join("project");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(h.dir.join(".config")).unwrap();
    for (root, name) in [(&h.dir, "global-skill"), (&dir, "repo-skill")] {
        let skill = root.join(".agents/skills").join(name);
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "---\ndescription: test\n---\n").unwrap();
    }
    let global = h.dir.join(".config/AGENTS.md");
    let local = dir.join("AGENTS.md");
    fs::write(&global, "global\n").unwrap();
    std::os::unix::fs::symlink(&global, h.dir.join("AGENTS.md")).unwrap();
    h.call(&["agent", "cwd", dir.to_str().unwrap()], Some(&agent));
    let mut request = json!({"op":"desktop-instructions","agent":agent,"cwd":"/ignored"});
    let reply = h.request(&request);
    let view = &reply["ok"];
    assert!(
        view["header"]
            .as_str()
            .unwrap()
            .contains(dir.to_str().unwrap())
    );
    let tail = view["tail"].as_str().unwrap();
    assert!(tail.contains("Preferred max context"));
    assert!(tail.contains("global-skill"));
    assert!(!tail.contains("repo-skill"));
    assert_eq!(
        view["files"],
        json!([{"path":global,"text":"global\n"},{"path":local,"text":null}])
    );
    assert!(!local.exists());
    request["edit"] = json!({"path":local,"before":null,"text":"first"});
    assert_eq!(h.request(&request)["ok"], true);
    assert!(h.request(&request)["error"].is_string());
    request["edit"] = json!({"path":local,"before":"first","text":"next 🦀\n"});
    assert_eq!(h.request(&request)["ok"], true);
    assert_eq!(fs::read_to_string(&local).unwrap(), "next 🦀\n");
    fs::write(&local, "external").unwrap();
    assert!(h.request(&request)["error"].is_string());
    assert_eq!(fs::read_to_string(&local).unwrap(), "external");
    request["edit"] = json!({"path":dir.join("other.md"),"before":null,"text":"no"});
    assert!(h.request(&request)["error"].is_string());
    assert_eq!(fs::read_to_string(&global).unwrap(), "global\n");
}

#[test]
fn ios_notification_settings_require_a_matching_provider_and_survive_restart() {
    let mut host = Host::new("ios-notifications");
    let mut q = json!({"op":"ios-notifications","device":"b".repeat(32),"topic":"test.ply","action":"status"});
    assert_eq!(
        host.request(&q)["ok"],
        json!({"available":false,"minutes":null,"automatic":false})
    );
    q["action"] = "enable".into();
    q["token"] = "a".repeat(64).into();
    q["minutes"] = 2.into();
    assert!(host.request(&q)["error"].is_string());
    fs::write(
        host.dir.join("apns.json"),
        r#"{"topic":"test.ply","production":false}"#,
    )
    .unwrap();
    fs::write(host.dir.join("apns.pem"), "fixture").unwrap();
    let saved = json!({"available":true,"minutes":2,"automatic":false});
    assert_eq!(host.request(&q)["ok"], saved);
    host.crash();
    fs::remove_file(host.dir.join("server.sock")).unwrap();
    host.start();
    q["action"] = "status".into();
    assert_eq!(host.request(&q)["ok"], saved);
    let desktop = json!({"op":"desktop","opened":{},"commands":true,"recent_input":true});
    let deadline = Instant::now() + Duration::from_secs(8);
    while host.request(&desktop)["ok"]["report_activity"] != true {
        assert!(Instant::now() < deadline, "Mac heartbeat not requested");
        std::thread::sleep(Duration::from_millis(50));
    }
    q["action"] = "disable".into();
    assert_eq!(
        host.request(&q)["ok"],
        json!({"available":true,"minutes":null,"automatic":false})
    );
}

#[test]
fn file_panes_read_bounded_host_text_only() {
    let host = Host::new("file-read");
    let read = |path: &std::path::Path| host.request(&json!({"op":"file-read","path":path}));
    let file = host.dir.join("My Notes.md");
    let text = "# Notes\n\n✓ Done";
    fs::write(&file, text).unwrap();
    assert_eq!(read(&file)["ok"], text);
    let link = host.dir.join("link");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(read(&link)["error"].is_string());
    assert!(read(&host.dir)["error"].is_string());
    assert!(read(std::path::Path::new("relative.md"))["error"].is_string());
    for invalid in [vec![0xff], vec![0], vec![b'a'; 512 * 1024 + 1]] {
        fs::write(&file, invalid).unwrap();
        assert!(read(&file)["error"].is_string());
    }
}

#[test]
fn prompts_list_owned_markdown_and_trusted_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let host = Host::new("prompts");
    let list = || host.request(&json!({"op":"prompts"}))["ok"].clone();
    assert_eq!(list(), json!([]));
    let dir = host.dir.join("prompts");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let shared = host.dir.join("shared.md");
    fs::write(&shared, "# Shared\r\nBody").unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&shared, dir.join("linked.md")).unwrap();
    fs::write(dir.join("local.md"), "# Local\n\n✓ Done\n").unwrap();
    fs::write(dir.join("notes.txt"), "skip").unwrap();
    fs::write(dir.join(".hidden.md"), "skip").unwrap();
    fs::write(dir.join("huge.md"), vec![b'a'; 256 * 1024 + 1]).unwrap();
    for part in ["part1", "part2", "part3", "part4", "part5"] {
        fs::write(dir.join(format!("{part}.md")), vec![b'a'; 250 * 1024]).unwrap();
    }
    let open = dir.join("open.md");
    fs::write(&open, "# Open").unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o666)).unwrap();
    symlink(&host.dir, dir.join("folder.md")).unwrap();
    let prompts = list();
    let names: Vec<_> = prompts
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["name"].as_str().unwrap(), p["error"].is_string()))
        .collect();
    assert_eq!(
        names,
        [
            ("folder", true),
            ("huge", true),
            ("linked", false),
            ("local", false),
            ("open", true),
            ("part1", false),
            ("part2", false),
            ("part3", false),
            ("part4", false),
            ("part5", true)
        ]
    );
    assert_eq!(prompts[2]["text"], "# Shared\r\nBody");
    assert_eq!(prompts[3]["text"], "# Local\n\n✓ Done\n");
    for i in 0..200 {
        fs::write(dir.join(format!("many{i}.md")), "").unwrap();
    }
    assert!(host.request(&json!({"op":"prompts"}))["error"].is_string());
    for i in 0..200 {
        fs::remove_file(dir.join(format!("many{i}.md"))).unwrap();
    }
    assert_eq!(list(), prompts);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(host.request(&json!({"op":"prompts"}))["error"].is_string());
}

#[test]
fn notify_is_an_explicit_rate_limited_ping_not_a_transcript_message() {
    let host = Host::new("agent-ping");
    let agent = host.root();
    let db = host.db();
    let snapshot = || host.request(&json!({"op":"desktop","opened":{},"pings":true}))["ok"].clone();
    assert_eq!(snapshot()["ping_head"], 0);
    assert!(
        !host
            .cmd()
            .args(["ui", "notify"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let notify = || host.call(&["ui", "notify"], Some(&agent));
    assert!(host.request(&json!({"op":"notify","caller":agent}))["error"].is_string());
    db.execute(
        "INSERT INTO events(agent,kind,body,time) VALUES(?,'user','private',1)",
        [&agent],
    )
    .unwrap();
    let turn = db.last_insert_rowid();
    db.execute(
        "INSERT INTO inbox VALUES(?,?,'queue','running')",
        (turn, &agent),
    )
    .unwrap();
    db.execute("UPDATE agents SET state='running' WHERE id=?", [&agent])
        .unwrap();
    assert!(
        host.request(&json!({"op":"notify","caller":agent,"args":["--agent","other"]}))["error"]
            .is_string()
    );
    assert!(
        host.request(&json!({"op":"notify","caller":agent,"args":["one\ntwo"]}))["error"]
            .is_string()
    );
    assert_eq!(
        host.call(
            &["ui", "notify", "Build failed — check signing"],
            Some(&agent)
        )["requested"],
        true
    );
    assert_eq!(notify()["requested"], false);
    let page = snapshot();
    assert_eq!(page["ping_head"], 1);
    assert_eq!(page["pings"][0]["message"], "Build failed — check signing");
    assert_eq!(page["pings"][0]["agent"], agent);
    assert!(!page["pings"].to_string().contains("private"));
    assert!(
        host.request(&json!({"op":"desktop","opened":{}}))["ok"]
            .get("pings")
            .is_none()
    );
    db.execute("UPDATE inbox SET state='interrupted' WHERE seq=?", [turn])
        .unwrap();
    assert_eq!(snapshot()["pings"], json!([]));
}

#[test]
fn session_title_runs_independently_and_respects_renames() {
    let host = Host::with_title_model("title", "test/title");
    let curl = host.dir.join("curl");
    fs::write(&curl, r#"#!/bin/sh
set -eu
case "$*" in
  */v1/chat/completions*)
    cat >> "$PLY_HOME/titles"
    echo >> "$PLY_HOME/titles"
    while [ ! -f "$PLY_HOME/release" ]; do sleep 0.01; done
    echo '{"choices":[{"finish_reason":"stop","message":{"content":"iCleanGreen project setup"}}]}' ;;
  */v1/pi/stream*)
    cat > "$PLY_HOME/main"
    echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"ok [STOP]"}],"stopReason":"stop"}}' ;;
  *) exit 1 ;;
esac
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let spawn = || {
        host.call(&["agent", "spawn", "-m", "astra", "-e", "medium"], None)["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let title = |id: &str| {
        host.db()
            .query_row("SELECT title FROM agents WHERE id=?", [id], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
    };
    let a = spawn();
    let b = spawn();
    let prompt = "clone example/icg (icleangreen) and set up a project in Ply";
    for id in [&a, &b] {
        host.call(&["agent", "send", id, prompt], None);
        host.call(&["agent", "wait", id], None);
    }
    let until = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(host.dir.join("titles"))
        .unwrap_or_default()
        .lines()
        .count()
        != 2
    {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    host.call(&["agent", "title", "--agent", &b, "MY NAME"], None);
    fs::write(host.dir.join("release"), "").unwrap();
    while title(&a) != "ICLEANGREEN PROJECT SETUP" {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    host.call(&["agent", "send", &a, "another task"], None);
    host.call(&["agent", "wait", &a], None);
    assert_eq!(title(&b), "MY NAME");
    assert!(
        !fs::read_to_string(host.dir.join("main"))
            .unwrap()
            .contains("ply agent title --auto")
    );
    let requests = fs::read_to_string(host.dir.join("titles")).unwrap();
    assert_eq!(requests.lines().count(), 2);
    for line in requests.lines() {
        let req: Value = serde_json::from_str(line).unwrap();
        assert_eq!(req["messages"][1]["content"], prompt);
        assert!(req.get("tools").is_none());
    }
}

#[test]
fn t3_history_counts_native_sessions_once_and_keeps_t3_only_threads() {
    let host = Host::new("t3");
    let home = host.dir.canonicalize().unwrap();
    let sessions = home.join(".codex/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let journal = sessions.join("rollout-cx.jsonl");
    let line = |kind: &str, payload: Value| {
        format!(
            "{}\n",
            json!({"timestamp":"2026-01-02T00:00:00Z","type":kind,"payload":payload})
        )
    };
    let message = |role: &str, text: &str| {
        let part = if role == "user" {
            "input_text"
        } else {
            "output_text"
        };
        line(
            "response_item",
            json!({"type":"message","role":role,"content":[{"type":part,"text":text}]}),
        )
    };
    fs::write(
        &journal,
        line("session_meta", json!({"id":"cx-1","cwd":home})) + &message("user", "native prompt"),
    )
    .unwrap();
    fs::write(
        sessions.join("rollout-cx2.jsonl"),
        line("session_meta", json!({"id":"cx-2","cwd":home})) + &message("user", "shared origin"),
    )
    .unwrap();
    let userdata = home.join(".t3/userdata");
    fs::create_dir_all(&userdata).unwrap();
    let t3 = Connection::open(userdata.join("statev2.sqlite")).unwrap();
    t3.execute_batch(
        "CREATE TABLE projection_projects(project_id TEXT PRIMARY KEY,title TEXT NOT NULL,workspace_root TEXT NOT NULL,deleted_at TEXT);
         CREATE TABLE projection_threads(thread_id TEXT PRIMARY KEY,project_id TEXT NOT NULL,title TEXT NOT NULL,model_selection_json TEXT,worktree_path TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,archived_at TEXT,deleted_at TEXT);
         CREATE TABLE projection_thread_messages(message_id TEXT PRIMARY KEY,thread_id TEXT NOT NULL,role TEXT NOT NULL,text TEXT NOT NULL,is_streaming INTEGER NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
         CREATE TABLE provider_session_runtime(thread_id TEXT PRIMARY KEY,provider_name TEXT NOT NULL,resume_cursor_json TEXT);
         CREATE TABLE orchestration_v2_projection_threads(thread_id TEXT PRIMARY KEY,project_id TEXT NOT NULL,title TEXT NOT NULL,active_provider_thread_id TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,archived_at TEXT,deleted_at TEXT,payload_json TEXT NOT NULL);
         CREATE TABLE orchestration_v2_projection_provider_threads(provider_thread_id TEXT PRIMARY KEY,thread_id TEXT,owner_node_id TEXT,payload_json TEXT NOT NULL);
         CREATE TABLE orchestration_v2_projection_messages(message_id TEXT PRIMARY KEY,thread_id TEXT NOT NULL,role TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,payload_json TEXT NOT NULL);
         INSERT INTO projection_projects VALUES('p','Tiles','/work/tiles',NULL);",
    )
    .unwrap();
    let thread = |id: &str, title: &str, lineage: Value| {
        let payload =
            json!({"worktreePath":null,"modelSelection":{"model":"gpt-5.5"},"lineage":lineage});
        t3.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES(?1,'p',?2,?1||'-pt','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z',NULL,NULL,?3)",
            [id, title, &payload.to_string()],
        )
        .unwrap();
    };
    let native = |id: &str, driver: &str, native: &str| {
        let payload =
            json!({"nativeThreadRef":{"driver":driver,"nativeId":native,"strength":"strong"}});
        t3.execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES(?1||'-pt',?1,NULL,?2)",
            [id, &payload.to_string()],
        )
        .unwrap();
    };
    let say = |thread: &str, id: &str, role: &str, text: &str| {
        t3.execute(
            "INSERT INTO orchestration_v2_projection_messages VALUES(?2,?1,?3,'2026-01-01T00:00:0'||length(?2),'2026-01-01T00:00:00Z',json_object('text',?4))",
            [thread, id, role, text],
        )
        .unwrap();
    };
    thread("wrapped", "Fix tiles", json!({}));
    native("wrapped", "codex", "cx-1");
    say("wrapped", "w1", "user", "t3 copy of native prompt");
    t3.execute("INSERT INTO provider_session_runtime VALUES('wrapped','codex','{\"threadId\":\"cx-stale\"}')", [])
        .unwrap();
    for fork in ["fork-a", "fork-b"] {
        thread(fork, "", json!({}));
        native(fork, "codex", "cx-2");
        say(fork, &format!("{fork}-1"), "user", fork);
    }
    thread("cursor", "Cursor work", json!({}));
    native("cursor", "cursor", "cur-1");
    say("cursor", "c1", "user", "plan the grid");
    say("cursor", "c2", "assistant", "grid planned");
    thread(
        "child",
        "New thread",
        json!({"parentThreadId":"cursor","relationshipToParent":"subagent"}),
    );
    say("child", "k1", "user", "check the edges");
    t3.execute_batch(
        "INSERT INTO projection_threads VALUES('legacy','p','Old thread','{\"provider\":\"claudeAgent\",\"model\":\"claude-opus-4-7\"}',NULL,'2025-06-01T00:00:00Z','2025-06-01T00:00:00Z',NULL,NULL);
         INSERT INTO projection_thread_messages VALUES('l1','legacy','user','legacy question',0,'2025-06-01T00:00:01Z','2025-06-01T00:00:01Z');
         INSERT INTO provider_session_runtime VALUES('legacy','claudeAgent','{\"resume\":\"gone-session\"}');",
    )
    .unwrap();
    drop(t3);
    let agents = || {
        let db = host.db();
        let mut stmt = db
            .prepare(
                "SELECT a.source||':'||a.external_id,a.title,a.cwd,a.model,coalesce(p.external_id,''),
                 (SELECT group_concat(body,'|') FROM events WHERE agent=a.id AND kind IN('user','assistant'))
                 FROM agents a LEFT JOIN agents p ON p.id=a.parent ORDER BY 1",
            )
            .unwrap();
        stmt.query_map([], |r| {
            Ok(json!([
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?
            ]))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
    };
    let report = host.call(&["import", "t3", home.join(".t3").to_str().unwrap()], None);
    assert_eq!(report["t3"]["omissions"], json!([]));
    let home = home.to_str().unwrap();
    let expected = |native: &str, codex: bool| {
        let mut rows = vec![
            json!(["codex:cx-1", "Fix tiles", home, "astra", "", native]),
            json!([
                "t3:child",
                "check the edges",
                "/work/tiles",
                "astra",
                "cursor",
                "check the edges"
            ]),
            json!([
                "t3:cursor",
                "Cursor work",
                "/work/tiles",
                "astra",
                "",
                "plan the grid|grid planned"
            ]),
            json!(["t3:fork-a", "fork-a", "/work/tiles", "astra", "", "fork-a"]),
            json!(["t3:fork-b", "fork-b", "/work/tiles", "astra", "", "fork-b"]),
            json!([
                "t3:legacy",
                "Old thread",
                "/work/tiles",
                "opus",
                "",
                "legacy question"
            ]),
        ];
        if codex {
            rows.insert(
                1,
                json!([
                    "codex:cx-2",
                    "shared origin",
                    home,
                    "astra",
                    "",
                    "shared origin"
                ]),
            );
        }
        rows
    };
    assert_eq!(agents(), expected("native prompt", false));
    host.call(&["import", "codex"], None);
    assert_eq!(agents(), expected("native prompt", true));
    fs::OpenOptions::new()
        .append(true)
        .open(&journal)
        .unwrap()
        .write_all(message("assistant", "native reply").as_bytes())
        .unwrap();
    let again = host.call(&["import", "t3"], None);
    assert_eq!(again["t3"]["sessions"], 1);
    assert_eq!(again["t3"]["unchanged_sources"], 5);
    assert_eq!(agents(), expected("native prompt|native reply", true));
    host.call(&["import"], None);
    assert_eq!(agents(), expected("native prompt|native reply", true));
    let mut status = host.request(&json!({"op":"import","action":"scan"}))["ok"].clone();
    let deadline = Instant::now() + Duration::from_secs(8);
    while status["busy"] == true {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
        status = host.request(&json!({"op":"import","action":"status"}))["ok"].clone();
    }
    let t3 = status["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "t3")
        .unwrap();
    assert_eq!((&t3["found"], &t3["matched"]), (&json!(6), &json!(6)));
    assert_eq!(
        status["shared"],
        json!([{"sources":["codex","t3"],"found":1,"matched":1}])
    );
}

#[test]
fn a_file_request_reaches_the_agent_without_its_contents() {
    let host = Host::new("file-request");
    let home = host.dir.canonicalize().unwrap();
    let curl = home.join("curl");
    fs::write(&curl, r#"#!/bin/sh
cat >> "$PLY_HOME/model-input"
echo 'data: {"type":"done","message":{"content":[{"type":"text","text":"<stop/>"}],"stopReason":"stop"}}'
"#).unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    let root = host.root();
    let child = host.call(
        &[
            "agent", "spawn", "-m", "astra", "-e", "high", "--title", "Worker",
        ],
        Some(&root),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let full = |id: &str| -> String {
        host.db()
            .query_row("SELECT id FROM agents WHERE id GLOB ?||'*'", [id], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let (root, child) = (full(&root), full(&child));
    let project = home.join("project");
    fs::create_dir(&project).unwrap();
    let env = project.join(".env");
    fs::write(&env, "KEEP=1\nAPI_KEY=old\n").unwrap();
    fs::set_permissions(&env, fs::Permissions::from_mode(0o640)).unwrap();
    let ask =
        |agent: &str, args: &[&str]| host.call(&[&["file", "request"], args].concat(), Some(agent));
    let env_args = [
        env.to_str().unwrap(),
        "--env",
        "API_KEY",
        "OTHER",
        "--note",
        "Test key",
    ];
    let request = ask(&child, &env_args);
    assert_eq!(request["state"], "pending");
    assert_eq!(ask(&child, &env_args)["id"], request["id"]);

    // No client is connected. Any client that opens the chat or its parent sees it later.
    let snapshot = |agent: &str| {
        let q = json!({"op":"desktop","opened":{agent:0},"file_requests":true,"usage":false});
        host.request(&q)["ok"]["file_requests"][agent].take()
    };
    assert_eq!(snapshot(&child)[0]["env"], json!(["API_KEY", "OTHER"]));
    assert!(snapshot(&child)[0]["title"].is_null());
    assert_eq!(snapshot(&root)[0]["title"], "Worker");
    let states = host.call(&["agent", "states", &root, "--local"], None);
    assert_eq!(states[0]["state"], "waiting_user");

    let secret = "sk-never-store 'this'";
    let fill = |body: Value| {
        let mut q = json!({"op":"file-fill"});
        q.as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        host.request(&q)
    };
    let blank = fill(json!({"id":request["id"],"env":{"API_KEY":"  "}}));
    assert!(blank["error"].as_str().unwrap().contains("at least one"));
    let saved = fill(json!({"id":request["id"],"env":{"API_KEY":format!("{secret}\n")}}));
    assert_eq!(saved["ok"]["state"], "done", "{saved}");
    assert_eq!(
        fs::read_to_string(&env).unwrap(),
        "KEEP=1\nAPI_KEY=\"sk-never-store 'this'\"\n"
    );
    assert_eq!(
        fs::metadata(&env).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(fill(json!({"id":request["id"],"env":{"API_KEY":"x"}}))["error"].is_string());
    assert!(snapshot(&root).is_null());
    assert_eq!(host.call(&["agent", "wait", &child], None)["state"], "idle");
    let input = fs::read_to_string(home.join("model-input")).unwrap();
    assert!(input.contains("The user set API_KEY in") && input.contains("Left blank: OTHER"));

    // Whole files never overwrite one the agent did not say would be replaced.
    let notes = project.join("notes.txt");
    let request = ask(&root, &[notes.to_str().unwrap()]);
    fs::write(&notes, "mine").unwrap();
    let taken = fill(json!({"id":request["id"],"text":secret}));
    assert!(
        taken["error"].as_str().unwrap().contains("not changed"),
        "{taken}"
    );
    assert_eq!(fs::read_to_string(&notes).unwrap(), "mine");
    fs::remove_file(&notes).unwrap();
    let upload = host.request(&json!({"op":"upload","name":"a.txt","offset":0,"base64":"c2stbmV2ZXItc3RvcmU=","final":true}));
    let path = upload["ok"]["path"].as_str().unwrap();
    let escape = fill(json!({"id":request["id"],"upload":env,"name":"a.txt"}));
    assert!(escape["error"].is_string() && env.exists());
    let saved = fill(json!({"id":request["id"],"upload":path,"name":"a.txt"}));
    assert_eq!(saved["ok"]["state"], "done", "{saved}");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "sk-never-store");
    assert_eq!(
        fs::metadata(&notes).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!fs::exists(path).unwrap());
    assert_eq!(fs::read_dir(&project).unwrap().count(), 2);

    let request = ask(&root, &[project.join("no").to_str().unwrap()]);
    assert!(host.request(&json!({"op":"file-decline","id":request["id"]}))["ok"].is_object());
    let request = ask(&root, &[project.join("later").to_str().unwrap()]);
    host.call(
        &["file", "cancel", request["id"].as_str().unwrap()],
        Some(&root),
    );
    assert_eq!(host.call(&["file", "requests"], None), json!([]));
    host.call(&["agent", "wait", &root], None);
    let input = fs::read_to_string(home.join("model-input")).unwrap();
    assert!(input.contains("from the file named \\\"a.txt\\\"") && input.contains("declined"));

    for file in fs::read_dir(&home).unwrap().flatten() {
        if file.file_type().unwrap().is_file() {
            let bytes = fs::read(file.path()).unwrap();
            assert!(
                !bytes.windows(14).any(|w| w == b"sk-never-store"),
                "{:?} kept the contents",
                file.path()
            );
        }
    }
}
