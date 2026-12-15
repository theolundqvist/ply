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
            ("Antigravity", "plywake login agy"),
            ("Claude", "plywake login claude"),
            ("Codex", "plywake login codex"),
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

// Keep interactive sign-in out of saved job logs and chat history.
pub(super) fn sign_in(command: &'static str) -> std::io::Result<()> {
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
