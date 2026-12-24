//! Exercise job supervision across separate CLI invocations, with no daemon.
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        // Force control socket paths beyond sun_path on both Darwin and Linux.
        let home =
            Self(std::env::temp_dir().join(format!("ply-jobs-{}-{}", ply::id(), "x".repeat(80))));
        fs::create_dir(&home.0).unwrap();
        home.cli(&["init"], "");
        home
    }
    fn cli(&self, args: &[&str], input: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ply"))
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("PLY_HOME", &self.0)
            .env_remove("PLY_AGENT")
            .env("SHELL", "/bin/sh")
            .env("PATH", "/usr/bin:/bin")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let end = Instant::now() + Duration::from_secs(8);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                panic!("timed out: {args:?}");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
    fn job(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.cli(&[&["job"][..], args].concat(), "")).unwrap()
    }
    fn wait_for_output(&self, id: &str, text: &str) {
        let path = self.0.join(format!("jobs/{id}.log"));
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let output = fs::read_to_string(&path).unwrap();
            if output.contains(text) {
                return;
            }
            assert!(Instant::now() < end, "missing {text:?} in {output:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn pipe_attach_forwards_eof_and_follows_until_a_silent_exit() {
    let home = Home::new();
    let job = home.job(&["run", "printf 'ready:'; cat; sleep 0.1; exit 23"]);
    let id = job["id"].as_str().unwrap();
    assert_eq!(home.job(&["status", id])["state"], "running");
    assert_eq!(home.cli(&["job", "attach", id], "test\n"), "ready:test\n");
    assert_eq!(home.job(&["wait", id])["code"], 23);
    let read = home.job(&["read", id, "6"]);
    assert_eq!(read["data"], "test\n");
    assert_eq!(read["eof"], true);
}

#[test]
fn wait_handles_immediate_exit_and_an_early_output_close() {
    let home = Home::new();
    for cmd in ["exit 17", "exec >/dev/null 2>&1; sleep 0.1; exit 17"] {
        let job = home.job(&["run", cmd]);
        let id = job["id"].as_str().unwrap();
        assert_eq!(home.job(&["wait", id])["code"], 17);
    }
}

#[test]
fn pty_honors_initial_size_resize_and_input() {
    let home = Home::new();
    let job = home.job(&[
        "pty",
        "--cols",
        "91",
        "--rows",
        "29",
        "/bin/bash",
        "-c",
        "stty size; read -t 10 line && stty size && echo answer=$line",
    ]);
    let id = job["id"].as_str().unwrap();
    home.wait_for_output(id, "29 91");
    home.job(&["resize", id, "72", "19"]);
    home.job(&["input", id, "hello\n"]);
    assert_eq!(home.job(&["wait", id])["code"], 0);
    let output = home.job(&["read", id]);
    let text = output["data"].as_str().unwrap();
    assert!(
        text.contains("19 72") && text.contains("answer=hello"),
        "{text:?}"
    );
}

#[test]
fn stop_allows_a_silent_job_to_handle_term() {
    let home = Home::new();
    let job = home.job(&[
        "run",
        "/bin/bash",
        "-c",
        "trap 'exit 42' TERM; (trap '' TERM; echo ready; exec sleep 20) & wait",
    ]);
    let id = job["id"].as_str().unwrap();
    home.wait_for_output(id, "ready");
    let stopped = home.job(&["stop", id]);
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["code"], 42);
}

#[test]
fn stop_escalates_and_cleans_up_separate_terminal_groups() {
    let home = Home::new();
    let job = home.job(&[
        "pty",
        "/bin/bash",
        "-c",
        r#"
        trap '' TERM HUP
        set -m
        /bin/bash -c 'trap "" TERM HUP; echo $$ > child; echo ready; exec sleep 20' &
        wait
    "#,
    ]);
    let id = job["id"].as_str().unwrap();
    home.wait_for_output(id, "ready");
    let child: i32 = fs::read_to_string(home.0.join("child"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let leader = job["pid"].as_i64().unwrap() as i32;
    assert_eq!(unsafe { libc::getsid(child) }, leader);
    assert_ne!(unsafe { libc::getpgid(child) }, leader);
    let stopped = home.job(&["stop", id]);
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped["code"], 128 + libc::SIGKILL);
    let end = Instant::now() + Duration::from_secs(3);
    while unsafe { libc::kill(child, 0) } == 0 {
        assert!(Instant::now() < end, "job group {child} still alive");
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn finished_and_stopped_jobs_leave_no_process_that_left_their_session() {
    let home = Home::new();
    let script = "cat /proc/self/cgroup > group; setsid sleep 300 & echo $! > pid; ";
    for end in ["", "exec sleep 300"] {
        let _ = fs::remove_file(home.0.join("pid"));
        let job = home.job(&["run", "--no-wake", &format!("{script}{end}")]);
        let id = job["id"].as_str().unwrap();
        if end.is_empty() {
            home.job(&["wait", id]);
        } else {
            let deadline = Instant::now() + Duration::from_secs(5);
            while fs::read_to_string(home.0.join("pid")).map_or(true, |s| s.is_empty()) {
                assert!(Instant::now() < deadline, "job did not start");
                thread::sleep(Duration::from_millis(10));
            }
            home.job(&["stop", id]);
        }
        // Hosts that refuse to delegate cgroups only get the session cleanup.
        if !fs::read_to_string(home.0.join("group"))
            .unwrap()
            .contains(id)
        {
            return;
        }
        let pid = fs::read_to_string(home.0.join("pid")).unwrap();
        let stat = PathBuf::from(format!("/proc/{}/stat", pid.trim()));
        let deadline = Instant::now() + Duration::from_secs(2);
        while fs::read_to_string(&stat).is_ok_and(|s| !s.contains(") Z")) {
            assert!(Instant::now() < deadline, "{pid} outlived its job");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
