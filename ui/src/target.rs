//! The execution host belongs to the workspace, never to the process or
//! to a mutable connection. A pane keeps its owner when window focus changes.
use std::{env, io, path::PathBuf, process::Command};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub(super) enum Target {
    #[default]
    Cloud,
    ThisMac,
}
use Target::*;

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

    pub(super) fn path(self) -> PathBuf {
        self.settings(support())
    }

    pub(super) fn is_mac(self) -> bool {
        self == ThisMac
    }

    pub(super) fn local_cli(self) -> io::Result<Command> {
        if !self.is_mac() {
            return Err(io::Error::other("Not a local workspace"));
        }
        cli(&home()?)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Cloud => "Cloud",
            ThisMac => "This Mac",
        }
    }
}

// Use only the bundled CLI, never a project, PATH lookup, or SSH alias.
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
    let mut cmd = Command::new(home.join("Applications/Ply.app/Contents/Helpers/ply"));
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_app_distinct_host_state() {
        let root = PathBuf::from("/Users/Test User");
        assert_eq!(Cloud.settings(root.clone()), root.join("settings.json"));
        assert_eq!(
            ThisMac.settings(root.clone()),
            root.join("Local/settings.json")
        );
        assert!(Cloud.local_cli().is_err());
        let cmd = cli(&root).unwrap();
        assert_eq!(
            cmd.get_program(),
            root.join("Applications/Ply.app/Contents/Helpers/ply")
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
    }
}
