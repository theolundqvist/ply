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
            ("Claude", "omp login anthropic"),
            ("Codex", "omp login openai-codex"),
            ("AGY", "agy login --no-browser"),
            ("AGY2", "agy2 login --no-browser"),
        ] {
            out.push(Entry::new(
                format!("Sign in to {name}"),
                "Open Terminal",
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
        let source = match s(&item["provider"]) {
            "agy" => "Antigravity · agy",
            "agy2" => "Antigravity · agy2",
            "claude" => "Claude",
            "codex" => "Codex",
            _ => continue,
        };
        let hint = if item["enabled"] == true {
            source.to_owned()
        } else {
            format!("{source} · Hidden")
        };
        out.push(Entry::new(
            s(&item["label"]),
            hint,
            Pick::Account(s(&item["id"]).into()),
        ));
    }
}

// Keep interactive sign-in out of saved job logs and chat history.
pub(super) fn sign_in(command: &'static str) -> std::io::Result<()> {
    use std::process::Command;
    let line = format!("{command} && plywake refresh-usage");
    if cfg!(target_os = "macos") {
        use std::{fs, os::unix::fs::PermissionsExt};
        let script = Preferences::path().with_file_name(format!("Sign in · {command}.command"));
        fs::create_dir_all(script.parent().unwrap())?;
        fs::write(
            &script,
            format!("#!/bin/sh\nexec /usr/bin/ssh -t scape-agent '{line}'\n"),
        )?;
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
