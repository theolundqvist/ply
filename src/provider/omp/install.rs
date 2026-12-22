use super::{PRIVATE, Result, compatible};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Seek},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
};

// Release asset digests from can1357/oh-my-pi v19.8.7. Never trust a checksum
// downloaded alongside the binary, and never run a downloaded install script.
const RELEASE: &str = "https://github.com/can1357/oh-my-pi/releases/download/v19.8.7";
fn asset() -> Result<(&'static str, u64, &'static str)> {
    Ok(match std::env::consts::ARCH {
        "aarch64" => (
            "omp-darwin-arm64",
            360_840_256,
            "de0b050e2df83f9d9243a9939d329b1d3116cea9f9283085cc5dcf3ec9324fc8",
        ),
        "x86_64" => (
            "omp-darwin-x64",
            376_961_728,
            "d10538224042b03dd1c679ae6d3b6185da746faa171ba7ac240c6083d4b6073c",
        ),
        _ => return Err("OMP is not available for this architecture".into()),
    })
}

pub(crate) fn setup(args: &[String]) -> Result<Value> {
    match args {
        [flag] if flag == "--check" => return Ok(json!({"installed":compatible().is_some()})),
        [flag] if flag == "--install" => (),
        _ => return Err("usage: ply setup-omp --check|--install".into()),
    }
    if compatible().is_none() {
        let (asset, size, hash) = asset()?;
        let bin = crate::home().join("bin");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&bin)?;
        install(&bin, size, hash, |out| {
            let status = Command::new("/usr/bin/curl")
                .args([
                    "--disable",
                    "--fail",
                    "--silent",
                    "--location",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--connect-timeout",
                    "20",
                    "--max-time",
                    "900",
                    "--max-filesize",
                    &size.to_string(),
                ])
                .arg(format!("{RELEASE}/{asset}"))
                .stdin(Stdio::null())
                .stdout(out)
                .status()?;
            if !status.success() {
                return Err(format!("Could not download OMP ({status}). Check your connection or install OMP manually.").into());
            }
            Ok(())
        })?;
    }
    Ok(json!({"installed":true}))
}

fn install(
    bin: &Path,
    size: u64,
    hash: &str,
    download: impl FnOnce(File) -> Result<()>,
) -> Result<()> {
    let mut target = bin.join("omp");
    if target.symlink_metadata().is_ok() {
        target = bin.join(PRIVATE);
    }
    if target.symlink_metadata().is_ok() {
        return Err(format!("Refusing to overwrite {}", target.display()).into());
    }
    let temp = bin.join(format!(".omp-{}", crate::id()));
    let mut file = File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| {
        download(file.try_clone()?)?;
        file.rewind()?;
        let mut digest = Sha256::new();
        if file.metadata()?.len() != size
            || io::copy(&mut file, &mut digest)? != size
            || format!("{:x}", digest.finalize()) != hash
        {
            return Err("OMP download failed verification".into());
        }
        file.set_permissions(fs::Permissions::from_mode(0o700))?;
        drop(file);
        // Atomic publication without replacing a user's install (or a racing installer).
        fs::hard_link(&temp, target)?;
        Ok(())
    })();
    let _ = fs::remove_file(temp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn setup_checks_only_on_request() {
        assert!(setup(&["--check".into(), "--install".into()]).is_err());
        assert!(setup(&[]).is_err());
        assert!(setup(&["--install".into(), "other".into()]).is_err());
        if let Ok((_, _, hash)) = asset() {
            assert_eq!(hash.len(), 64);
        }
    }

    #[test]
    fn only_a_verified_complete_download_is_published_without_overwriting() {
        let bin = std::env::temp_dir().join(crate::id());
        fs::create_dir(&bin).unwrap();
        let hash = format!("{:x}", Sha256::digest(b"good"));
        let put = |bytes: &[u8]| install(&bin, 4, &hash, |mut out| Ok(out.write_all(bytes)?));
        assert!(put(b"bad").is_err());
        assert!(put(b"fake").is_err());
        assert!(fs::read_dir(&bin).unwrap().next().is_none());
        put(b"good").unwrap();
        let exe = bin.join("omp");
        assert_eq!(
            fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::write(&exe, "user").unwrap();
        put(b"good").unwrap();
        assert_eq!(fs::read(bin.join(PRIVATE)).unwrap(), b"good");
        assert!(put(b"good").is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"user");
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 2);
        fs::remove_dir_all(bin).unwrap();
    }
}
