//! One execution target per desktop process, selected before opening the
//! instance lock. No mutable "current host" for reconnects, uploads or drafts.
use std::{env, io, path::PathBuf, process::Command, sync::OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Target {
    Cloud,
    ThisMac,
}
use Target::*;

static ACTIVE: OnceLock<Target> = OnceLock::new();

pub(super) fn select(target: Target) {
    ACTIVE.set(target).expect("desktop target already selected");
}

pub(super) fn current() -> Target {
    *ACTIVE.get_or_init(|| Cloud)
}

pub(super) fn is_mac() -> bool {
    current() == ThisMac
}

fn home() -> io::Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| io::Error::other("Expected an absolute home directory"))
}

pub(super) fn support() -> PathBuf {
    home().expect("HOME").join(if cfg!(target_os = "macos") {
        "Library/Application Support/Ply"
    } else {
        ".config/ply"
    })
}

impl Target {
    pub(super) fn settings(self, base: PathBuf) -> PathBuf {
        match self {
            Cloud => base,
            ThisMac => base.join("Local"),
        }
        .join("settings.json")
    }

    pub(super) fn app(self, home: &std::path::Path) -> PathBuf {
        let parent = home.join("Applications/Ply.app");
        match self {
            Cloud => parent,
            ThisMac => parent.join("Contents/Helpers/Ply Local.app"),
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn label(self) -> &'static str {
        match self {
            Cloud => "Cloud",
            ThisMac => "This Mac",
        }
    }
}

// The macOS app and the embedded local workspace have different bundle IDs.
// Resolve the CLI from the managed bundle, never PATH, a project, or an SSH alias.
fn cli(home: &std::path::Path) -> io::Result<Command> {
    let state = home.join(".ply-local");
    let mut paths = vec![
        state.join("bin"),
        home.join(".local/bin"),
        home.join(".cargo/bin"),
        home.join(".bun/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
        "/usr/sbin".into(),
        "/sbin".into(),
    ];
    if let Some(path) = env::var_os("PATH") {
        paths.extend(env::split_paths(&path).filter(|p| p.is_absolute()));
    }
    let mut cmd = Command::new(Cloud.app(home).join("Contents/Helpers/ply"));
    cmd.current_dir(home)
        .env("PLY_HOME", state)
        .env("PLY_QUOTA", "1")
        .env("PATH", env::join_paths(paths).map_err(io::Error::other)?);
    for key in [
        "PLY_HOST",
        "PLY_AGENT",
        "PLY_SHELL_SEQ",
        "PLY_DISPLAY_FILE",
        "PLY_INSPECT_FILE",
        "PLY_GATEWAY_URL",
        "PLY_GATEWAY_TOKEN_FILE",
    ] {
        cmd.env_remove(key);
    }
    Ok(cmd)
}

pub(super) fn local_cli() -> io::Result<Command> {
    if !is_mac() {
        return Err(io::Error::other("Open the This Mac workspace first"));
    }
    cli(&home()?)
}

#[cfg(any(target_os = "macos", test))]
impl Target {
    fn new_chat_url(self) -> &'static str {
        match self {
            Cloud => "ply-cloud://new-chat",
            ThisMac => "ply-local://new-chat",
        }
    }

    fn accepts(self, url: &str) -> bool {
        url.strip_suffix('/').unwrap_or(url) == self.new_chat_url()
    }
}

#[cfg(target_os = "macos")]
mod launch {
    use super::*;
    use crate::{Action, Preview};
    use async_channel::Receiver;
    use gpui::{Context, Window};

    // Register before GPUI starts: a cold launch may receive the URL before
    // there is a window. Only one bit crosses workspaces, never a prompt,
    // command, project, attachment, or session ID.
    pub(crate) fn requests(app: &gpui::Application) -> Receiver<()> {
        let (tx, rx) = async_channel::bounded(1);
        app.on_open_urls(move |urls| {
            if urls.iter().any(|url| current().accepts(url)) {
                let _ = tx.try_send(());
            }
        });
        rx
    }

    impl Preview {
        pub(crate) fn listen_for_chats(rx: Receiver<()>, cx: &mut Context<Self>) {
            cx.spawn(async move |view, cx| {
                while rx.recv().await.is_ok() {
                    if view
                        .update(cx, |v, cx| {
                            v.workspace.new_chat = true;
                            v.open_requested_chat(cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }

        // Restore the destination first; never replace drafts (even unsent ones).
        pub(crate) fn open_requested_chat(&mut self, cx: &mut Context<Self>) {
            if !self.workspace.loaded
                || self.initial
                || self.workspace.quitting
                || !std::mem::take(&mut self.workspace.new_chat)
            {
                return;
            }
            self.apply_name(cx);
            self.panel = None;
            self.viewer = None;
            self.leader = None;
            if !self.panes[&self.tabs[self.current].focus].blank(cx) {
                self.new_chat(cx);
            }
            self.refocus_needed = true;
            cx.activate(true);
            cx.notify();
        }

        pub(crate) fn start_on(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
            if target == current() {
                self.run_action(Action::New, w, cx);
                return;
            }
            let task = cx.background_executor().spawn(async move {
                let app = target.app(&home()?);
                let status = Command::new("/usr/bin/open")
                    .arg("-a")
                    .arg(app)
                    .arg(target.new_chat_url())
                    .status()?;
                if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other("Check the Ply installation"))
                }
            });
            cx.spawn(async move |view, cx| {
                if let Err(e) = task.await {
                    let _ = view.update(cx, |v, cx| {
                        v.error = Some(format!("Could not open {}: {e}", target.label()).into());
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }
}
#[cfg(target_os = "macos")]
pub(super) use launch::requests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_apps_and_local_state() {
        let root = PathBuf::from("/Users/Test User");
        assert_eq!(Cloud.settings(root.clone()), root.join("settings.json"));
        for file in [
            "instance.lock",
            "draft-files",
            "usage.json",
            "extensions.json",
        ] {
            assert_ne!(
                Cloud.settings(root.clone()).with_file_name(file),
                ThisMac.settings(root.clone()).with_file_name(file)
            );
        }
        assert_eq!(
            ThisMac.app(&root),
            Cloud.app(&root).join("Contents/Helpers/Ply Local.app")
        );
        let cmd = cli(&root).unwrap();
        assert_eq!(
            cmd.get_program(),
            Cloud.app(&root).join("Contents/Helpers/ply")
        );
        let env = cmd.get_envs().collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            env[std::ffi::OsStr::new("PLY_HOME")],
            Some(root.join(".ply-local").as_os_str())
        );
        assert_eq!(env[std::ffi::OsStr::new("PLY_HOST")], None);
        assert_eq!(
            env[std::ffi::OsStr::new("PLY_QUOTA")],
            Some(std::ffi::OsStr::new("1"))
        );
        assert_eq!(env[std::ffi::OsStr::new("PLY_GATEWAY_URL")], None);
        assert!(local_cli().is_err());
    }

    #[test]
    fn only_a_blank_chat_can_cross_workspaces() {
        for target in [Cloud, ThisMac] {
            assert!(target.accepts(target.new_chat_url()));
            assert!(!target.accepts(&format!("{}?command=id", target.new_chat_url())));
            assert!(!target.accepts("ply://chat/12345678"));
        }
        assert!(!ThisMac.accepts(Cloud.new_chat_url()));
        assert!(!Cloud.accepts(ThisMac.new_chat_url()));
    }
}
