use crate::{Connection, Result, quota, registry::agy_profile};
use std::{
    env, fs,
    hash::{BuildHasher, RandomState},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
};

const AUTH: &str = "antigravity-oauth-token";

pub(crate) fn agy_directory(profile: &str) -> String {
    if profile == "agy" {
        "antigravity-cli".into()
    } else {
        format!("antigravity-cli-{}", &profile[3..])
    }
}

fn wrapper() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    std::iter::once(crate::home().join("bin"))
        .chain(env::split_paths(&path))
        .map(|dir| dir.join("agy2"))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

pub(crate) fn agy2_shared() -> bool {
    wrapper().is_some()
}

pub(crate) fn agy_command(profile: &str) -> Command {
    if profile == "agy2"
        && let Some(path) = wrapper()
    {
        return Command::new(path);
    }
    let mut command = Command::new("agy");
    if profile != "agy" {
        command.arg("--app-data-dir").arg(agy_directory(profile));
    }
    command
}

pub(crate) fn agy_profiles() -> Vec<String> {
    let mut profiles = Vec::new();
    if let Some(home) = env::var_os("HOME")
        && let Ok(entries) = fs::read_dir(PathBuf::from(home).join(".gemini"))
    {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let profile = if name == "antigravity-cli" {
                "agy".to_owned()
            } else if let Some(slot) = name
                .to_str()
                .and_then(|s| s.strip_prefix("antigravity-cli-"))
                && !slot.is_empty()
            {
                format!("agy{slot}")
            } else {
                continue;
            };
            if agy_profile(&profile) && entry.path().join(AUTH).is_file() {
                profiles.push(profile);
            }
        }
    }
    if profiles.is_empty() {
        profiles.push("agy".into());
        if agy2_shared() {
            profiles.push("agy2".into());
        }
    }
    profiles.sort_unstable_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    profiles
}

pub(crate) fn login_agy() -> Result<()> {
    let root = PathBuf::from(env::var_os("HOME").ok_or("HOME missing")?).join(".gemini");
    fs::create_dir_all(&root)?;
    let lock = fs::File::open(&root)?;
    lock.try_lock()
        .map_err(|_| "An Antigravity login is already in progress")?;
    let mut slot = 1;
    let mut profile = "agy".to_owned();
    while root.join(agy_directory(&profile)).join(AUTH).try_exists()? {
        slot += 1;
        profile = format!("agy{slot}");
    }
    eprintln!("Signing in to Antigravity ({profile})");
    let status = agy_command(&profile)
        .args(["login", "--no-browser"])
        .status()?;
    if !status.success() {
        return Err(format!("{profile} login exited with {status}").into());
    }
    Ok(())
}

pub(super) fn candidates(
    db: &Connection,
    sticky: Option<&str>,
) -> Result<impl Iterator<Item = String>> {
    let mut profiles = agy_profiles();
    if let Some(name) = sticky
        && !profiles.iter().any(|p| p == name)
    {
        profiles.push(name.to_owned());
    }
    let random = RandomState::new();
    let mut ranked = Vec::with_capacity(profiles.len());
    for profile in profiles {
        let left = quota::agy_remaining(db, &profile)?;
        let priority = match left {
            Some(0.) => continue,
            _ if sticky == Some(profile.as_str()) => 3.,
            Some(f) if f >= 0.2 => 2.,
            None => 1.,
            Some(f) => f,
        };
        ranked.push((priority, random.hash_one(&profile), profile));
    }
    ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Ok(ranked.into_iter().map(|(_, _, name)| name))
}
