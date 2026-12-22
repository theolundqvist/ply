//! The Mac app can use an existing OMP installation or explicitly install a private
//! copy. Never download an executable as a side effect of discovery or inference.
pub(super) mod stdio;
use super::Result;
use std::{
    env,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

// A manually installed bin/omp, including a symlink, must not be overwritten.
const PRIVATE: &str = "omp-ply-19.8.7";
fn executable() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let bin = crate::home().join("bin");
    [bin.join(PRIVATE), bin.join("omp")]
        .into_iter()
        .chain(
            env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("omp")),
        )
        .find(|path| {
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

fn version(text: &str) -> Option<(u32, u32, u32)> {
    let text = text.trim();
    let mut fields = text.strip_prefix("omp/").unwrap_or(text).split('.');
    let version = (
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    );
    fields.next().is_none().then_some(version)
}

// A successful `omp login` alone doesn't mean this OMP can do local inference.
fn supported(path: &Path) -> bool {
    let probe =
        crate::process_group::output(Command::new(path).arg("--version"), Duration::from_secs(5));
    probe.is_ok_and(|out| {
        out.status.success()
            && std::str::from_utf8(&out.stdout)
                .ok()
                .and_then(version)
                .is_some_and(|v| v >= (19, 8, 7))
    })
}

fn compatible() -> Option<PathBuf> {
    executable().filter(|path| supported(path))
}

pub(crate) fn command() -> Command {
    if cfg!(target_os = "macos") {
        // A login launched by Finder doesn't necessarily run with the daemon's PATH.
        Command::new(executable().unwrap_or_else(|| crate::home().join("bin/omp")))
    } else {
        Command::new("omp")
    }
}

pub(crate) fn login(name: &str) -> Result<()> {
    let provider = match name {
        "claude" => "anthropic",
        "codex" => "openai-codex",
        _ => return Err("Expected claude or codex".into()),
    };
    let mut cmd = if cfg!(target_os = "macos") {
        Command::new(compatible().ok_or(MISSING)?)
    } else {
        command()
    };
    if !cmd.args(["login", provider]).status()?.success() {
        return Err(format!("{name} login did not complete").into());
    }
    Ok(())
}

pub(super) const MISSING: &str =
    "Claude and Codex need OMP 19.8.7 or later on this Mac. In Ply, choose ⌘K → Add account.";

#[cfg(any(test, target_os = "macos"))]
mod install;
#[cfg(target_os = "macos")]
pub(crate) use install::setup;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn login_requires_a_recognized_current_version_and_successful_probe() {
        let path = env::temp_dir().join(crate::id());
        for (text, status, expected) in [
            ("omp/19.8.6", 0, false),
            ("omp/19.8.7", 0, true),
            ("omp/19.10.0", 0, true),
            ("20.0.0", 0, true),
            ("omp/19.8.7", 1, false),
            ("", 0, false),
            ("other/22.0.0", 0, false),
        ] {
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\ntest \"$1\" = --version || exit 2\necho '{text}'\nexit {status}\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(supported(&path), expected, "{text} ({status})");
        }
        fs::remove_file(path).unwrap();
    }
}
