use super::*;
use crate::target::Target;
use std::{
    io::{self, BufRead, BufReader, Error},
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard},
};

pub(super) fn entries(
    target: Target,
    usage: &quota::Usage,
    out: &mut Vec<Entry>,
    page: Page,
    id: &str,
    input: &str,
) {
    let accounts = rows(&usage.data["accounts"]);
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
    if usage.local_login_pending {
        let progress = usage.sign_in.as_deref().unwrap_or("Signing in…");
        out.push(Entry::new(progress, "This Mac", Pick::Info));
        if page == AddAccount {
            return;
        }
    } else if page == AddAccount {
        for (name, cmd) in [
            ("Antigravity", "ply login agy"),
            ("Claude", "ply login claude"),
            ("Codex", "ply login codex"),
        ] {
            let terminal = name == "Antigravity";
            let mut entry = Entry::new(
                format!("Sign in to {name}"),
                if terminal {
                    "Open Terminal"
                } else {
                    "Open browser"
                },
                Pick::SignIn(cmd),
            );
            if target.is_mac() {
                entry = entry.detail(if terminal {
                    "Requires the Antigravity CLI on this Mac"
                } else {
                    "Uses Oh My Pi (OMP) on this Mac"
                });
            }
            out.push(entry);
        }
        for a in accounts.iter().filter(|a| a["enabled"] == false) {
            out.push(Entry::new(
                s(&a["label"]),
                "Show in usage",
                Pick::AccountUpdate(json!({"op":"account","id":a["id"],"enabled":true})),
            ));
        }
        return;
    } else {
        let add = Entry::new(
            "Add account",
            "Sign in",
            Pick::Run(Action::Show(AddAccount)),
        );
        out.push(add.detail(usage.sign_in.as_deref().unwrap_or_default()));
    }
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

// Keep stdin open for interactive logins. A host login can be replaced by
// dropping stdin, but local OMP waits for its loopback callback even on EOF.
type Login = Mutex<(u64, Option<std::process::ChildStdin>)>;

fn login_slot(target: Target) -> &'static Login {
    static CLOUD: Login = Mutex::new((0, None));
    static MAC: Login = Mutex::new((0, None));
    match target {
        Target::Cloud => &CLOUD,
        Target::ThisMac => &MAC,
    }
}

impl Preview {
    // Adding an account and renewing a stale account share the same consent flow.
    pub(crate) fn sign_in(
        &mut self,
        command: &'static str,
        label: Option<String>,
        email: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming || self.quota.local_login_pending {
            return;
        }
        let name = match command {
            "ply login claude" => "Claude",
            "ply login codex" => "Codex",
            "ply login agy" => "Antigravity",
            _ => return,
        };
        let target = self.target;
        let slot = login_slot(target);
        let ticket = {
            let mut current = slot.lock().unwrap();
            *current = (current.0 + 1, None);
            current.0
        };
        let terminal = command == "ply login agy";
        // Block repeat local sign-ins during setup as well as the browser flow.
        // This also covers stale-row renewals.
        let local_browser = target.is_mac() && !terminal;
        self.quota.local_login_pending = local_browser;
        self.quota.sign_in = Some(if terminal {
            "Opening Terminal…".into()
        } else if local_browser {
            "Checking for OMP…".into()
        } else {
            "Opening browser…".into()
        });
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let result = async {
                if local_browser && !prepare_omp(target, &view, cx, name).await? {
                    return Ok(None);
                }
                let label = label.as_deref().unwrap_or(name);
                let (opened, ready) = async_channel::bounded(1);
                let prompt = match &email {
                    Some(email) => format!("Choose {email} in your browser."),
                    None => format!("Finish signing in to {label} in your browser."),
                };
                let task = cx
                    .background_executor()
                    .spawn(async move { login(target, command, email.as_deref(), ticket, opened) });
                if local_browser || ready.recv().await.is_ok() {
                    let _ = view.update_in(cx, |v, _, cx| {
                        if slot.lock().unwrap().0 == ticket {
                            v.quota.sign_in = Some(prompt);
                            cx.notify();
                        }
                    });
                }
                task.await?;
                Ok::<_, io::Error>(Some(if terminal {
                    "Finish signing in to Antigravity in Terminal.".into()
                } else if local_browser {
                    // The user can choose a different identity in the browser.
                    format!("{name} sign-in complete.")
                } else {
                    format!("Signed in to {label}.")
                }))
            }
            .await;
            {
                let mut current = slot.lock().unwrap();
                if current.0 != ticket {
                    return;
                }
                current.1 = None;
            }
            let _ = view.update_in(cx, |v, _, cx| {
                v.quota.local_login_pending = false;
                if matches!(result, Ok(Some(_))) && !terminal {
                    v.request_quota(json!({"op":"quota"}), cx);
                }
                v.quota.sign_in = result.unwrap_or_else(|e| Some(format!("Sign-in failed: {e}")));
                cx.notify();
            });
            cx.background_executor()
                .timer(std::time::Duration::from_secs(15))
                .await;
            if slot.lock().unwrap().0 == ticket {
                let _ = view.update_in(cx, |v, _, cx| {
                    v.quota.sign_in = None;
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

// A failed check is not evidence that OMP is missing. Only an explicit false
// result may lead to the install prompt. Never surface child output in the UI.
fn setup_omp(mut cli: Command, flag: &str) -> io::Result<bool> {
    let output = cli
        .args(["setup-omp", flag])
        .stderr(Stdio::null())
        .output()?;
    if output.status.success()
        && let Ok(data) = serde_json::from_slice::<Value>(&output.stdout)
        && let Some(installed) = data["installed"].as_bool()
        && (installed || flag == "--check")
    {
        return Ok(installed);
    }
    Err(Error::other(if flag == "--check" {
        "Couldn’t check for OMP on this Mac. Try again."
    } else {
        "Check your connection or install OMP 19.8.7 or later in ~/.local/bin."
    }))
}

async fn prepare_omp(
    target: Target,
    view: &WeakEntity<Preview>,
    cx: &mut AsyncWindowContext,
    name: &str,
) -> io::Result<bool> {
    if cx
        .background_executor()
        .spawn(async move { setup_omp(target.local_cli()?, "--check") })
        .await?
    {
        return Ok(true);
    }
    let Ok(false) = view.update_in(cx, |v, _, _| std::mem::replace(&mut v.confirming, true)) else {
        return Ok(false);
    };
    let detail = "Ply needs Oh My Pi (OMP) 19.8.7 or later for Claude and Codex on this Mac. \
                  Ply will download about 380 MB from GitHub, verify it and install a private copy \
                  in ~/.ply-local/bin without replacing your existing OMP. \
                  Sign-in will then open in your browser.";
    let approved = cx
        .prompt(
            PromptLevel::Info,
            &format!("Install Oh My Pi to sign in to {name}?"),
            Some(detail),
            &["Cancel", "Install and continue"],
        )
        .await
        == Ok(1);
    if view
        .update_in(cx, |v, _, cx| {
            v.confirming = false;
            if approved {
                v.quota.sign_in = Some("Installing OMP… This can take a few minutes.".into());
            }
            cx.notify();
        })
        .is_err()
        || !approved
    {
        return Ok(false);
    }
    cx.background_executor()
        .spawn(async move { setup_omp(target.local_cli()?, "--install") })
        .await
}

// SSH forwarding and local OMP bind the same loopback port per provider.
// Keep the guard in the worker until the child exits, even across tab switches.
struct Callback {
    provider: &'static str,
    port: u16,
    _guard: MutexGuard<'static, ()>,
}

fn callback(command: &str) -> io::Result<Option<Callback>> {
    static CLAUDE: Mutex<()> = Mutex::new(());
    static CODEX: Mutex<()> = Mutex::new(());
    let (provider, port, lock) = match command {
        "ply login claude" => ("claude", 54545, &CLAUDE),
        "ply login codex" => ("codex", 1455, &CODEX),
        _ => return Ok(None),
    };
    let guard = lock
        .try_lock()
        .map_err(|_| Error::other("Finish the other browser sign-in for this provider first."))?;
    Ok(Some(Callback {
        provider,
        port,
        _guard: guard,
    }))
}

// Keep interactive sign-in out of saved job logs and chat history.
fn login(
    target: Target,
    command: &'static str,
    email: Option<&str>,
    ticket: u64,
    ready: async_channel::Sender<()>,
) -> io::Result<()> {
    let Some(callback) = callback(command)? else {
        return terminal(target, command);
    };
    let slot = login_slot(target);
    let port = callback.port;
    let local = target.is_mac();
    let mut login = if local {
        let mut cli = target.local_cli()?;
        cli.args(["login", callback.provider]);
        cli
    } else if let Some(host) = crate::remote::host()? {
        let mut ssh = Command::new("/usr/bin/ssh");
        ssh.args([
            "-T",
            "-oBatchMode=yes",
            "-oConnectTimeout=6",
            "-oControlPath=none",
            "-oExitOnForwardFailure=yes",
        ])
        .arg(format!("-L127.0.0.1:{port}:127.0.0.1:{port}"))
        .arg(host)
        .arg(format!("~/.local/bin/{command} 2>&1"));
        ssh
    } else {
        let mut sh = Command::new("sh");
        sh.args(["-c", &format!("exec {command} 2>&1")]);
        sh
    };
    let mut child = login
        .stdin(Stdio::piped())
        // OMP opens the browser itself on a local Mac. Only a host login
        // needs its URL forwarded to the desktop.
        .stdout(if local { Stdio::null() } else { Stdio::piped() })
        .stderr(Stdio::null())
        .spawn()?;
    let stdin = child.stdin.take();
    {
        let mut current = slot.lock().unwrap();
        if current.0 == ticket {
            current.1 = stdin;
        }
    }
    let stdout = child.stdout.take();
    // Dropping Child alone would leave SSH forwarding after releasing the port guard.
    let mut abort = |error| {
        let _ = child.kill();
        let _ = child.wait();
        error
    };
    let mut opened = false;
    for line in stdout
        .into_iter()
        .flat_map(|out| BufReader::new(out).lines())
    {
        let mut url = line.map_err(&mut abort)?;
        if opened || !url.starts_with("https://") {
            continue;
        }
        if slot.lock().unwrap().0 != ticket {
            break;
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
        if !Command::new(opener)
            .arg(url)
            .status()
            .map_err(&mut abort)?
            .success()
        {
            return Err(abort(Error::other("Could not open the browser")));
        }
        opened = true;
        let _ = ready.try_send(());
    }
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else if local || opened {
        Err(Error::other("The browser login did not complete"))
    } else {
        Err(Error::other("Could not start the login on the host"))
    }
}

// Terminal starts a fresh shell. Mirror the bundled CLI's directory, home,
// PATH and explicit unsets, without writing other environment values to disk.
fn local_terminal(cli: &Command) -> io::Result<String> {
    fn text(s: Option<&std::ffi::OsStr>) -> io::Result<&str> {
        s.and_then(|s| s.to_str())
            .ok_or_else(|| Error::other("Invalid Ply path"))
    }
    let home = shlex::try_quote(text(cli.get_current_dir().map(|dir| dir.as_os_str()))?)
        .map_err(Error::other)?;
    let mut words = vec!["exec".to_owned(), "/usr/bin/env".to_owned()];
    for (key, value) in cli.get_envs() {
        if value.is_none() {
            words.extend(["-u".into(), text(Some(key))?.to_owned()]);
        }
    }
    for key in ["PLY_HOME", "PATH"] {
        let value = cli.get_envs().find(|(k, _)| k == &key).and_then(|(_, v)| v);
        words.push(format!("{key}={}", text(value)?));
    }
    words.push(text(Some(cli.get_program()))?.to_owned());
    words.extend(["login".into(), "agy".into()]);
    let line = shlex::try_join(words.iter().map(String::as_str)).map_err(Error::other)?;
    Ok(format!("cd {home} && {line}"))
}

// Antigravity asks for a code to be pasted back.
fn terminal(target: Target, command: &str) -> std::io::Result<()> {
    let line = if target.is_mac() {
        local_terminal(&target.local_cli()?)?
    } else if let Some(host) = crate::remote::host()? {
        format!("exec /usr/bin/ssh -t {host} '~/.local/bin/{command}'")
    } else {
        format!("exec {command}")
    };
    if cfg!(target_os = "macos") {
        use std::{fs, io::Write, os::unix::fs::PermissionsExt};
        let script = target
            .path()
            .with_file_name(format!("Sign in · {command}.command"));
        let parent = script.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        writeln!(file, "#!/bin/sh\n{line}")?;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o700))?;
        file.persist(&script)?;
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

#[cfg(test)]
mod tests {
    use super::{Command, Target, callback, local_terminal, login_slot, setup_omp};

    #[test]
    fn logins_are_independent_but_browser_ports_are_shared() {
        assert!(!std::ptr::eq(
            login_slot(Target::Cloud),
            login_slot(Target::ThisMac)
        ));
        let codex = callback("ply login codex").unwrap().unwrap();
        assert!(callback("ply login codex").is_err());
        assert!(callback("ply login claude").unwrap().is_some());
        assert!(callback("ply login agy").unwrap().is_none());
        drop(codex);
        assert!(callback("ply login codex").unwrap().is_some());
    }

    #[test]
    fn reopening_add_account_during_setup_or_loopback_does_not_offer_another_login() {
        use super::{Accounts, AddAccount, Pick, entries};
        let mut usage = crate::quota::Usage::default();
        usage.local_login_pending = true;
        for progress in ["Installing OMP…", "Choose an account in your browser."] {
            usage.sign_in = Some(progress.into());
            for page in [Accounts, AddAccount] {
                let mut out = vec![];
                entries(Target::ThisMac, &usage, &mut out, page, "", "");
                assert_eq!(out[0].title, progress);
                assert!(matches!(out[0].pick, Pick::Info));
                assert!(!out.iter().any(|e| matches!(e.pick, Pick::SignIn(_))));
            }
        }
        usage.local_login_pending = false;
        let mut out = vec![];
        entries(Target::ThisMac, &usage, &mut out, AddAccount, "", "");
        assert!(out.iter().any(|e| matches!(e.pick, Pick::SignIn(_))));
        assert!(out.iter().all(|e| e.detail.contains("on this Mac")));
        out.clear();
        entries(Target::Cloud, &usage, &mut out, AddAccount, "", "");
        assert!(out.iter().all(|e| !e.detail.contains("on this Mac")));
    }

    #[test]
    fn setup_requires_an_explicit_successful_answer() {
        let reply = |json: &str, status: &str| {
            let mut cli = Command::new("/bin/sh");
            cli.args([
                "-c",
                r#"test "$1" = setup-omp || exit 2; echo "$DATA"; exit "$STATUS""#,
                "ply",
            ])
            .env("DATA", json)
            .env("STATUS", status);
            cli
        };
        let missing = r#"{"installed":false}"#;
        let ready = r#"{"installed":true}"#;
        assert!(!setup_omp(reply(missing, "0"), "--check").unwrap());
        assert!(setup_omp(reply(ready, "0"), "--check").unwrap());
        assert!(setup_omp(reply("{}", "0"), "--check").is_err());
        assert!(setup_omp(reply(missing, "1"), "--check").is_err());
        assert!(setup_omp(reply(missing, "0"), "--install").is_err());
        assert!(setup_omp(reply(ready, "0"), "--install").unwrap());
    }

    #[test]
    fn terminal_uses_the_local_cli_and_never_inherits_a_host_override() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("Test User's $HOME");
        fs::create_dir(&home).unwrap();
        let exe = home.join("Ply Helper");
        fs::write(
            &exe,
            "#!/bin/sh\necho \"$PWD|$PLY_HOME|$PATH|$PLY_HOST|$1|$2\"\n",
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let mut cli = Command::new(&exe);
        cli.current_dir(&home)
            .env("PLY_HOME", home.join(".ply-local"))
            .env("PATH", "/usr/bin:/bin")
            .env_remove("PLY_HOST")
            .env("UNRELATED", "do-not-write");
        let line = local_terminal(&cli).unwrap();
        assert!(!line.contains("do-not-write"));
        let output = Command::new("/bin/sh")
            .args(["-c", &line])
            .env("PLY_HOST", "cloud")
            .output()
            .unwrap();
        assert!(output.status.success());
        let home = home.display();
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{home}|{home}/.ply-local|/usr/bin:/bin||login|agy\n")
        );
    }
}
