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
// The browser may offer another signed-in account, so name the one to pick first.
pub(crate) fn sign_in(command: &'static str, email: Option<&str>) -> std::io::Result<()> {
    use std::process::Command;
    let mut line = match email {
        Some(email) => {
            let note = format!("Log in as {email} in the browser.");
            let note = shlex::try_quote(&note).map_err(std::io::Error::other)?;
            format!("printf '%s\\n\\n' {note}; ")
        }
        None => String::new(),
    };
    if let Some(host) = crate::remote::host()? {
        line.push_str(&format!(
            "exec /usr/bin/ssh -t {host} '~/.local/bin/{command}'"
        ));
    } else {
        line.push_str(&format!("exec {command}"));
    }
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
