use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

/// A folder that exists, and what to tell whoever expected the original one.
pub struct Workdir {
    pub path: String,
    pub notice: Option<String>,
}

/// Return `cwd`, recreating it empty if it is gone. Falls back to a folder that
/// works, so a missing directory never stops a command, a job or an agent.
pub fn ensure(cwd: &str) -> Workdir {
    let wanted = Path::new(cwd);
    if usable(wanted) {
        return Workdir {
            path: cwd.into(),
            notice: None,
        };
    }
    match restore(wanted) {
        Ok(()) => {
            let mut notice = format!(
                "The working directory {cwd} was missing. Ply recreated it, but it is empty: earlier files or a Git checkout there were not restored."
            );
            // Without its checkout, a nested worktree resolves to the repository around it.
            if let Ok(real) = fs::canonicalize(wanted)
                && let Some(root) = real.ancestors().find(|p| p.join(".git").exists())
            {
                notice.push_str(&format!(
                    " Git commands here now act on {}.",
                    root.display()
                ));
            }
            Workdir {
                path: cwd.into(),
                notice: Some(notice),
            }
        }
        Err(err) => {
            let path = fallback();
            let notice = format!(
                "The working directory {cwd} is unavailable and could not be created ({err}). Running in {path} instead. Choose another with `ply agent cwd DIR`."
            );
            Workdir {
                path,
                notice: Some(notice),
            }
        }
    }
}

/// `cwd` if it works, otherwise the fallback. Creates nothing and reports nothing.
pub fn existing(cwd: String) -> String {
    if usable(Path::new(&cwd)) {
        cwd
    } else {
        fallback()
    }
}

/// The caller's directory, even if it was deleted underneath the process.
pub fn current() -> PathBuf {
    env::current_dir()
        .ok()
        .or_else(|| {
            env::var_os("PWD")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        })
        .unwrap_or_else(|| fallback().into())
}

// Looking up "." needs the same search permission as entering the directory.
fn usable(path: &Path) -> bool {
    !path.as_os_str().is_empty() && fs::metadata(path.join(".")).is_ok()
}

fn fallback() -> String {
    env::var("HOME")
        .into_iter()
        .chain(crate::home().into_os_string().into_string())
        .find(|p| Path::new(p).is_absolute() && usable(Path::new(p)))
        .unwrap_or_else(|| "/".into())
}

// Only ever creates directories, so nothing that exists is replaced.
fn restore(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not an absolute path",
        ));
    }
    fs::create_dir_all(follow(path)?)?;
    fs::metadata(path.join(".")).map(drop)
}

// create_dir_all refuses a dangling link, so resolve links to the missing target.
fn follow(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        let Some(link) = path.ancestors().find(|p| p.is_symlink() && !p.exists()) else {
            return Ok(path);
        };
        let target = link.with_file_name("").join(fs::read_link(link)?);
        let rest = path.strip_prefix(link).unwrap();
        path = if rest.as_os_str().is_empty() {
            target
        } else {
            target.join(rest)
        };
    }
    Err(io::Error::other("too many symbolic links"))
}
