use super::*;

pub(super) fn entries(data: &Value, out: &mut Vec<Entry>, page: Page, id: &str, input: &str) {
    let accounts = rows(&data["accounts"]);
    if page == EditAccount {
        if let Some(item) = accounts.iter().find(|r| r["id"] == id) {
            if !input.is_empty() {
                out.push(Entry::new(
                    "Save account name",
                    "Enter",
                    Pick::AccountUpdate(json!({"op":"account","id":id,"label":input})),
                ));
            }
            let enabled = item["enabled"] == true;
            out.push(Entry::new(
                if enabled {
                    "Hide from usage"
                } else {
                    "Show in usage"
                },
                s(&item["label"]),
                Pick::AccountUpdate(json!({"op":"account","id":id,"enabled":!enabled})),
            ));
        }
        return;
    }
    if page == AddAccount {
        for (name, cmd) in [
            ("Antigravity", "ply login agy"),
            ("Claude", "ply login claude"),
            ("Codex", "ply login codex"),
        ] {
            out.push(Entry::new(
                format!("Sign in to {name}"),
                if name == "Antigravity" {
                    "Open Terminal"
                } else {
                    "Open browser"
                },
                Pick::SignIn(cmd),
            ));
        }
        for a in accounts.iter().filter(|a| a["enabled"] == false) {
            out.push(Entry::new(
                s(&a["label"]),
                "Show in usage",
                Pick::AccountUpdate(json!({"op":"account","id":a["id"],"enabled":true})),
            ));
        }
        return;
    }
    out.push(Entry::new(
        "Add account",
        "Sign in",
        Pick::Run(Action::Show(AddAccount)),
    ));
    out.push(Entry::new("Refresh accounts", "", Pick::RefreshAccounts));
    for item in accounts {
        let mut hint = match s(&item["provider"]) {
            profile if registry::agy_profile(profile) => format!("Antigravity · {profile}"),
            "claude" => "Claude".into(),
            "codex" => "Codex".into(),
            _ => continue,
        };
        if item["enabled"] != true {
            hint.push_str(" · Hidden");
        }
        out.push(Entry::new(
            s(&item["label"]),
            hint,
            Pick::Account(s(&item["id"]).into()),
        ));
    }
}

// Holding the current login's stdin keeps it waiting; dropping it cancels the login.
static LOGIN: std::sync::Mutex<(u64, Option<std::process::ChildStdin>)> =
    std::sync::Mutex::new((0, None));

// Keep interactive sign-in out of saved job logs and chat history.
// Blocks until the login ends. False means a newer login replaced it.
pub(crate) fn sign_in(command: &'static str, email: Option<&str>) -> std::io::Result<bool> {
    use std::{
        io::{BufRead, BufReader, Error},
        process::{Command, Stdio},
    };
    // The provider redirects the browser to this port on the host.
    let port = match command {
        "ply login claude" => 54545,
        "ply login codex" => 1455,
        _ => return terminal(command).map(|()| true),
    };
    let mut login = if let Some(host) = crate::remote::host()? {
        let mut ssh = Command::new("/usr/bin/ssh");
        ssh.args(["-T", "-oBatchMode=yes", "-oConnectTimeout=6", "-oControlPath=none"])
            .arg(format!("-L127.0.0.1:{port}:127.0.0.1:{port}"))
            .arg(host)
            .arg(format!("~/.local/bin/{command} 2>&1"));
        ssh
    } else {
        let mut sh = Command::new("sh");
        sh.args(["-c", &format!("exec {command} 2>&1")]);
        sh
    };
    let ticket = {
        let mut current = LOGIN.lock().unwrap();
        *current = (current.0 + 1, None);
        current.0
    };
    let mut child = login
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdin = child.stdin.take();
    {
        let mut current = LOGIN.lock().unwrap();
        if current.0 == ticket {
            current.1 = stdin;
        }
    }
    let mut opened = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let mut url = line?;
        if opened || !url.starts_with("https://") {
            continue;
        }
        if let (54545, Some(email)) = (port, email) {
            let hint = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("login_hint", email)
                .finish();
            url = format!("{url}&{hint}");
        }
        let opener = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        if !Command::new(opener).arg(url).status()?.success() {
            return Err(Error::other("Could not open the browser"));
        }
        opened = true;
    }
    let status = child.wait()?;
    if LOGIN.lock().unwrap().0 != ticket {
        return Ok(false);
    }
    if status.success() {
        Ok(true)
    } else if opened {
        Err(Error::other("The browser login did not complete"))
    } else {
        Err(Error::other("Could not start the login on the host"))
    }
}

// Antigravity asks for a code to be pasted back.
fn terminal(command: &str) -> std::io::Result<()> {
    use std::process::Command;
    let line = if let Some(host) = crate::remote::host()? {
        format!("exec /usr/bin/ssh -t {host} '~/.local/bin/{command}'")
    } else {
        format!("exec {command}")
    };
    if cfg!(target_os = "macos") {
        use std::{fs, os::unix::fs::PermissionsExt};
        let script = Preferences::path().with_file_name(format!("Sign in · {command}.command"));
        fs::create_dir_all(script.parent().unwrap())?;
        fs::write(&script, format!("#!/bin/sh\n{line}\n"))?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
        if !Command::new("/usr/bin/open")
            .arg("-a")
            .arg("Terminal")
            .arg(script)
            .status()?
            .success()
        {
            return Err(std::io::Error::other("Could not open Terminal"));
        }
    } else {
        let mut child = Command::new("x-terminal-emulator")
            .args(["-e", "sh", "-c", &line])
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    Ok(())
}
