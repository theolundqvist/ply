//! Local permission. No synced preference, CLI action, daemon message or
//! Cloud/Local tab selection can grant it. Both workspaces use the same switch.
#[cfg(target_os = "macos")]
use super::{phone::ssh::Server, remote, target};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

#[cfg(target_os = "macos")]
const SESSION: &str = include_str!("cloud_bash/session.py");

struct Approval {
    #[cfg(target_os = "macos")]
    destination: String,
    encoded: String,
}

impl Approval {
    #[cfg(target_os = "macos")]
    fn current() -> io::Result<Self> {
        let alias = remote::host()?.ok_or_else(|| io::Error::other("Set up a Cloud host first"))?;
        let server = Server::current()?;
        Ok(Self {
            destination: server.destination(),
            encoded: serde_json::json!({"version":1,"alias":alias,"server":server}).to_string(),
        })
    }

    // Only the fresh, verified destination ever reaches the subprocess. Disk
    // state is an equality check, never a source of command-line arguments.
    fn matches(&self, path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        path.symlink_metadata().is_ok_and(|m| {
            m.is_file()
                && m.permissions().mode() & 0o077 == 0
                && m.len() == self.encoded.len() as u64
        }) && fs::read(path).is_ok_and(|b| b == self.encoded.as_bytes())
    }
    fn save(&self, path: &Path) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(self.encoded.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod desktop {
    use super::*;
    use crate::{Page, Preview};
    use gpui::{prelude::*, *};
    use std::{
        io::{BufRead, BufReader},
        path::PathBuf,
        process::{ChildStdin, Command, Stdio},
    };

    fn path() -> PathBuf {
        target::support().join("cloud-bash.json")
    }

    #[derive(Default, Clone, Copy, PartialEq)]
    enum Phase {
        #[default]
        Waiting,
        Connecting,
        Reconnecting,
        Online,
        Running,
        MissingClient,
        HostChanged,
        CheckSsh,
        Unavailable,
        RevokedNotSaved,
    }

    #[derive(Default)]
    pub(crate) struct Access {
        enabled: bool,
        checking: bool,
        generation: u64,
        owner: Option<ChildStdin>,
        status: Phase,
        destination: String,
        count: u64,
    }
    impl Global for Access {}

    pub(crate) fn install(cx: &mut App) {
        cx.set_global(Access {
            enabled: path().is_file(),
            ..Default::default()
        });
        cx.on_app_quit(|cx| {
            cx.global_mut::<Access>().stop();
            std::future::ready(())
        })
        .detach();
    }

    impl Access {
        pub(crate) fn row(&self) -> (&'static str, String) {
            if !self.enabled {
                return (
                    if self.checking { "Checking…" } else { "Off" },
                    if self.status == Phase::CheckSsh {
                        "Could not verify your Cloud host. Check the SSH connection and try again."
                    } else {
                        "Let your Cloud account run commands as you while Ply is open."
                    }
                    .into(),
                );
            }
            let dest = if self.destination.is_empty() {
                "Cloud"
            } else {
                &self.destination
            };
            let hint = match self.status {
                Phase::RevokedNotSaved => return (
                    "Not saved",
                    "Stopped. Could not clear approval on disk. Select to retry before quitting."
                        .into(),
                ),
                Phase::MissingClient => {
                    return (
                        "Missing helper",
                        "Update the Linux daemon to install the mac command. Select to turn off."
                            .into(),
                    );
                }
                Phase::HostChanged => {
                    return (
                        "Host changed",
                        "Access paused. Turn off and approve the new destination.".into(),
                    );
                }
                Phase::CheckSsh => {
                    return (
                        "Check SSH",
                        "Access paused. Check your trusted SSH connection or turn off.".into(),
                    );
                }
                Phase::Unavailable => {
                    return (
                        "Unavailable",
                        "Mac command runner unavailable. Select to turn off.".into(),
                    );
                }
                Phase::Waiting => "On · waiting",
                Phase::Connecting => "Connecting…",
                Phase::Reconnecting => "On · reconnecting",
                Phase::Online => "On",
                Phase::Running => "On · running",
            };
            (
                if self.checking { "Checking…" } else { hint },
                format!(
                    "{dest} · Commands this session: {} · Select to turn off",
                    self.count
                ),
            )
        }
        fn stop(&mut self) {
            self.generation += 1;
            self.checking = false;
            self.owner = None; // EOF revokes even if SSH is hung or Bash is running.
            self.status = Phase::Waiting;
        }
        fn disable(&mut self) -> io::Result<()> {
            self.stop();
            match fs::remove_file(path()) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    self.status = Phase::RevokedNotSaved;
                    return Err(e);
                }
                _ => (),
            }
            *self = Self {
                generation: self.generation,
                ..Default::default()
            };
            Ok(())
        }

        fn start(approval: Approval, cx: &mut App) -> io::Result<()> {
            let access = cx.global_mut::<Self>();
            if !access.enabled || !approval.matches(&path()) {
                access.status = Phase::HostChanged;
                return Ok(());
            }
            access.destination = approval.destination;
            access.status = Phase::Unavailable;
            let mut child = Command::new("/usr/bin/python3")
                .args(["-I", "-u", "-c", SESSION, &approval.encoded])
                .current_dir(std::env::var_os("HOME").unwrap())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let owner = child.stdin.take().unwrap();
            let (send, events) = async_channel::bounded(8);
            std::thread::Builder::new()
                .name("cloud-bash-status".into())
                .spawn(move || {
                    for line in BufReader::new(child.stdout.take().unwrap())
                        .lines()
                        .map_while(Result::ok)
                    {
                        if send.send_blocking(line).is_err() {
                            break;
                        }
                    }
                    let _ = child.wait();
                })?;
            access.generation += 1;
            let generation = access.generation;
            access.owner = Some(owner);
            access.status = Phase::Connecting;
            cx.spawn(async move |cx| {
                loop {
                    let event = events.recv().await;
                    let done = cx.update(|cx| {
                        let state = cx.global_mut::<Self>();
                        if state.generation != generation {
                            return true;
                        }
                        state.status = match event.as_deref() {
                            Ok("running") => {
                                state.count += 1;
                                Phase::Running
                            }
                            Ok("online") => Phase::Online,
                            Ok("offline") => Phase::Reconnecting,
                            Ok("missing") => Phase::MissingClient,
                            _ => {
                                state.owner = None;
                                if state.status == Phase::MissingClient {
                                    state.status
                                } else {
                                    Phase::Unavailable
                                }
                            }
                        };
                        cx.refresh_windows();
                        event.is_err()
                    });
                    if done {
                        break;
                    }
                }
            })
            .detach();
            Ok(())
        }
    }

    // Restore only when the user has actually opened Cloud. A Local-only
    // launch never initiates SSH connections on behalf of this preference.
    pub(crate) fn connected(cx: &mut App) {
        let state = cx.global_mut::<Access>();
        if !state.enabled
            || state.owner.is_some()
            || state.checking
            || state.status == Phase::RevokedNotSaved
        {
            return;
        }
        state.checking = true;
        let generation = state.generation;
        let check = cx
            .background_executor()
            .spawn(async { Approval::current() });
        cx.spawn(async move |cx| {
            let result = check.await;
            cx.update(|cx| {
                let state = cx.global_mut::<Access>();
                if generation != state.generation {
                    return;
                }
                state.checking = false;
                if let Ok(approval) = result {
                    let _ = Access::start(approval, cx);
                } else {
                    state.status = Phase::CheckSsh;
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }

    impl Preview {
        pub(crate) fn toggle_cloud_bash(&mut self, w: &mut Window, cx: &mut Context<Self>) {
            let state = cx.global_mut::<Access>();
            if state.enabled {
                if let Err(e) = state.disable() {
                    self.error = Some(
                        format!("Mac access stopped, but could not remove approval: {e}").into(),
                    );
                }
                cx.notify();
                return;
            }
            if state.checking || self.confirming {
                return;
            }
            state.checking = true;
            let generation = state.generation;
            let menu = self.panel.as_ref().unwrap().input.entity_id();
            let check = cx
                .background_executor()
                .spawn(async { Approval::current() });
            cx.notify();
            cx.spawn_in(w, async move |view, cx| {
                let result = check.await;
                let valid = |v: &Preview| {
                    v.foreground && v.panel.as_ref().is_some_and(|p| {
                        p.page == Page::Settings && p.input.entity_id() == menu
                    })
                };
                let Ok(true) = view.update_in(cx, |v, _, cx| {
                    let state = cx.global_mut::<Access>();
                    if state.generation != generation {
                        return false;
                    }
                    if let Err(e) = &result {
                        state.checking = false;
                        state.status = Phase::CheckSsh;
                        v.error = Some(format!("Could not verify Cloud: {e}").into());
                        cx.notify();
                        return false;
                    }
                    if !valid(v) {
                        state.checking = false;
                        return false;
                    }
                    v.confirming = true;
                    true
                }) else {
                    return;
                };
                let approval = result.unwrap();
                let title = format!("Allow {} to run Bash on this Mac?", approval.destination);
                let detail = "Every agent and process using this Cloud account can run commands as you, \
                    including reading, changing or deleting your files. There are no per-command prompts.\n\n\
                    Ply remembers this approval and reconnects when you use Cloud. Turn it off here to \
                    stop access. That cannot undo changes or stop detached apps.";
                let allowed = cx
                    .prompt(PromptLevel::Warning, &title, Some(detail), &["Cancel", "Allow Bash"])
                    .await == Ok(1);
                let _ = view.update_in(cx, |v, _, cx| {
                    v.confirming = false;
                    let state = cx.global_mut::<Access>();
                    if state.generation != generation {
                        return;
                    }
                    state.checking = false;
                    if allowed && valid(v) && let Err(e) = approval.save(&path()).and_then(|_| {
                        cx.global_mut::<Access>().enabled = true;
                        Access::start(approval, cx)
                    }) {
                        v.error = Some(format!("Could not enable Mac Bash: {e}").into());
                    }
                    cx.notify();
                });
            }).detach();
        }
    }
}
#[cfg(target_os = "macos")]
pub(super) use desktop::{Access, connected, install};

#[cfg(test)]
mod tests {
    use super::Approval;
    #[test]
    fn private_and_bound_to_the_exact_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("approval");
        let a = Approval {
            #[cfg(target_os = "macos")]
            destination: "test".into(),
            encoded: "server-a".into(),
        };
        let b = Approval {
            #[cfg(target_os = "macos")]
            destination: "test".into(),
            encoded: "server-b".into(),
        };
        assert!(!a.matches(&path));
        a.save(&path).unwrap();
        assert!(a.matches(&path));
        assert!(!b.matches(&path));
        let link = dir.path().join("symlink");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(!a.matches(&link));
        std::fs::remove_file(&path).unwrap();
        assert!(!a.matches(&path));
    }
}
