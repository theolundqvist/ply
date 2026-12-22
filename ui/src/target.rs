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

    fn ready(self, home: &std::path::Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let executable = |path: PathBuf| {
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        let app = self.app(home);
        app.join("Contents/Info.plist").is_file()
            && match self {
                Cloud => executable(app.join("Contents/MacOS/Ply")),
                ThisMac => {
                    executable(app.join("Contents/MacOS/Ply Local"))
                        && executable(Cloud.app(home).join("Contents/Helpers/ply"))
                }
            }
    }

    fn open(
        self,
        home: &std::path::Path,
        repair: impl FnOnce() -> io::Result<()>,
        mut opener: Command,
    ) -> io::Result<()> {
        if self == ThisMac && !self.ready(home) {
            repair()?;
        }
        if !self.ready(home) {
            return Err(io::Error::other(
                "The app bundle is still incomplete · see ~/Library/Logs/Ply-update.log",
            ));
        }
        let output = opener
            .arg("-a")
            .arg(self.app(home))
            .arg(self.new_chat_url())
            .output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = stderr.split_whitespace().collect::<Vec<_>>().join(" ");
            let reason = reason.replace(&*home.to_string_lossy(), "~");
            let detail: String = reason
                .chars()
                .filter(|c| !c.is_control())
                .take(180)
                .collect();
            return Err(io::Error::other(if detail.is_empty() {
                format!("macOS open: {}", output.status)
            } else {
                detail
            }));
        }
        Ok(())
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
            if self.workspace.installing_local {
                return;
            }
            let root = home();
            self.workspace.installing_local =
                target == ThisMac && root.as_ref().is_ok_and(|home| !target.ready(home));
            self.error = None;
            cx.notify();
            let task = cx.background_executor().spawn(async move {
                target.open(
                    &root?,
                    crate::workspace::repair_local,
                    Command::new("/usr/bin/open"),
                )
            });
            cx.spawn(async move |view, cx| {
                let result = task.await;
                let _ = view.update(cx, |v, cx| {
                    v.workspace.installing_local = false;
                    if let Err(e) = result {
                        v.error = Some(format!("Could not open {}: {e}", target.label()).into());
                    }
                    cx.notify();
                });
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
    fn legacy_cloud_only_install_repairs_before_opening_a_blank_chat() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("Test User");
        let helpers = Cloud.app(&home).join("Contents/Helpers");
        let app = ThisMac.app(&home);
        let opener = || {
            let mut open = Command::new("/bin/sh");
            open.args(["-c", r#"test "$#" = 3 && test "$1" = -a && test "$2" = "$expected" && test "$3" = 'ply-local://new-chat'"#, "open"])
                .env("expected", &app);
            open
        };
        let failed = ThisMac.open(&home, || Ok(()), opener()).unwrap_err();
        assert!(failed.to_string().contains("incomplete"));
        ThisMac
            .open(
                &home,
                || {
                    std::fs::create_dir_all(app.join("Contents/MacOS"))?;
                    std::fs::write(app.join("Contents/Info.plist"), "fixture")?;
                    std::fs::copy("/bin/true", app.join("Contents/MacOS/Ply Local"))?;
                    assert!(!ThisMac.ready(&home)); // The daemon must ship too.
                    std::fs::copy("/bin/true", helpers.join("ply"))?;
                    Ok(())
                },
                opener(),
            )
            .unwrap();
        assert!(!Cloud.ready(&home));
        ThisMac
            .open(
                &home,
                || panic!("a healthy install must not update"),
                opener(),
            )
            .unwrap();
        let mut failure = Command::new("/bin/sh");
        failure.args(["-c", r#"echo "Could not open $2" >&2; exit 1"#, "open"]);
        let error = ThisMac.open(&home, || unreachable!(), failure).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Could not open ~/Applications/Ply.app/Contents/Helpers/Ply Local.app"
        );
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
