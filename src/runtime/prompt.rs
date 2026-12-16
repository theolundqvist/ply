use crate::{Result, home};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    env,
    fmt::Write,
    fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
};

const COMMANDS: &str = "Shell: Bash, separate stdout/stderr. Persistent jobs: job. Host: ply --help, ply commands QUERY. ply spawn runs a subagent in the background; --root creates an independent root. Session costs: ply usage [ID]. Desktop actions affect the user’s screen: ply ui --help. Model aliases: astra sol opus fable neon. Board: vb. MCP: mcp [SERVICE [TOOL --help]]. Show the user only: display FILE... or display --table JSON.\n\
Context: context meter/list/read/drop/replace/restore. Manage context for performance and cost.\n\
Batched agent/job notices support silent completion via NO_REPLY.\n\
Only use `ply notify` if the user requested a ping or must act urgently. Explain why in chat first. Never for routine questions, approvals, progress or completion. Do not retry.\n\
Lead with what changed or needs attention. Use **bold** for key results, `code` for commands and identifiers, and *italics* sparingly for emphasis.\n\
Use `ply view` to see what’s in the user’s pane, and `ply revise SEQ OLD NEW` or `ply fold SEQ...` to keep your updates easy to follow.\n";

fn describe(path: &Path) -> io::Result<String> {
    let mut lines = BufReader::new(fs::File::open(path)?).lines();
    if lines.next().transpose()?.as_deref() != Some("---") {
        return Ok(String::new());
    }
    let mut description = String::new();
    let mut multiline = false;
    for line in lines {
        let line = line?;
        if line == "---" {
            break;
        }
        if multiline {
            if !line.starts_with(char::is_whitespace) {
                break;
            }
            if !description.is_empty() {
                description.push(' ');
            }
            description.push_str(line.trim());
        } else if let Some(value) = line.strip_prefix("description:") {
            let value = value.trim();
            if matches!(value, "|" | ">" | "|-" | ">-") {
                multiline = true;
            } else {
                return Ok(value.trim_matches(['\'', '"']).to_owned());
            }
        }
    }
    Ok(description)
}

fn discover(root: &Path, skills: &mut BTreeMap<String, PathBuf>) -> Result<()> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path().join("SKILL.md");
        if path.is_file() {
            skills.insert(entry.file_name().to_string_lossy().into_owned(), path);
        }
    }
    Ok(())
}

fn parts(
    agent: &str,
    parent: Option<&str>,
    cwd: &Path,
    title_auto: bool,
    model: &str,
    meter: &super::meter::Meter,
) -> Result<(String, String)> {
    let mut text = format!(
        "Ply agent {agent} · {model} · {}\n{COMMANDS}",
        cwd.display()
    );
    if let Some(parent) = parent {
        writeln!(
            text,
            "You’re a subagent. Communicate with your parent via IPC (`ply send {parent} -- 'message'`) instead of user-facing chat."
        )?;
    }
    if let Some(window) = meter.window {
        writeln!(text, "Route input limit: {window} tokens.")?;
    }
    if let Some(price) = meter.cache_price() {
        writeln!(text, "Relative cache rates: {price}.")?;
    }
    if title_auto {
        text.push_str(
            "Automatic tab title: ply title --auto 'SEARCH INDEX' (1–2 uppercase words).\n",
        );
    }
    if crate::provider::acp_profile(model).is_some() {
        text.push_str("Read images with the native image reader. AGY terminal bridge: ply shell '{\"commands\":[{\"command\":\"pwd\",\"timeout\":0,\"limit\":null}],\"parallel\":false}'. Schema: ply shell --help. Context edits start a fresh AGY session next turn.\n");
    } else {
        text.push_str("Read pixels privately: inspect IMAGE... (model only).\n");
    }
    let header = text;
    let mut text = String::new();
    let mut skills = BTreeMap::new();
    if let Some(user) = env::var_os("HOME") {
        let root = Path::new(&user);
        for dir in [
            ".agents/skills",
            ".omp/agent/skills",
            ".claude/skills",
            ".codex/skills",
        ] {
            discover(&root.join(dir), &mut skills)?;
        }
    }
    let home = home();
    discover(&home.join("skills"), &mut skills)?;
    let ancestors: Vec<_> = cwd.ancestors().collect();
    for dir in std::iter::once(home.as_path()).chain(ancestors.into_iter().rev()) {
        for root in [
            ".agents/skills",
            ".omp/skills",
            ".claude/skills",
            ".ply/skills",
        ] {
            discover(&dir.join(root), &mut skills)?;
        }
    }
    if !skills.is_empty() {
        text.push_str("\nSkills:\n");
        for (name, path) in skills {
            writeln!(text, "{name}: {} — {}", path.display(), describe(&path)?)?;
        }
    }
    writeln!(
        text,
        "\nPreferred max context: {} tokens (advisory).",
        meter.preferred
    )?;
    Ok((header, text))
}

fn paths(cwd: &Path) -> Result<Vec<PathBuf>> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let config = env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"));
    let ancestors: Vec<_> = cwd.ancestors().collect();
    for dir in config
        .iter()
        .map(PathBuf::as_path)
        .chain([home().as_path()])
        .chain(ancestors.into_iter().rev())
    {
        let file = dir.join("AGENTS.md");
        if file.try_exists()? && seen.insert(fs::canonicalize(&file)?) {
            files.push(file);
        }
    }
    Ok(files)
}

pub(super) fn system(
    agent: &str,
    parent: Option<&str>,
    cwd: &Path,
    title_auto: bool,
    model: &str,
    meter: &super::meter::Meter,
) -> Result<String> {
    let (mut text, tail) = parts(agent, parent, cwd, title_auto, model, meter)?;
    for file in paths(cwd)? {
        writeln!(
            text,
            "\n{}:\n{}",
            file.display(),
            fs::read_to_string(&file)?
        )?;
    }
    text.push_str(&tail);
    Ok(text)
}

const MAX_EDIT_BYTES: usize = 1024 * 1024;

fn read_editor_file(path: &Path) -> Result<String> {
    use std::io::Read;
    if !path.is_file() {
        return Err(format!("{} is not a regular file", path.display()).into());
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_EDIT_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_EDIT_BYTES {
        return Err(format!("{} exceeds the 1 MiB editor limit", path.display()).into());
    }
    Ok(text)
}

pub(crate) fn desktop(db: &rusqlite::Connection, q: &Value) -> Result<Value> {
    let id = q["agent"].as_str().ok_or("Missing session")?;
    let (cwd, model, auto, parent): (PathBuf, String, bool, Option<String>) = if id.is_empty() {
        let path = PathBuf::from(q["cwd"].as_str().ok_or("Missing directory")?);
        (
            if path.as_os_str().is_empty() {
                env::current_dir()?
            } else {
                path
            },
            q["model"].as_str().ok_or("Missing model")?.to_owned(),
            true,
            None,
        )
    } else {
        db.query_row(
            "SELECT cwd,model,title_source='auto',parent FROM agents WHERE id=?",
            [id],
            |r| {
                Ok((
                    PathBuf::from(r.get::<_, String>(0)?),
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                ))
            },
        )?
    };
    let mut files = paths(&cwd)?;
    let local = cwd.join("AGENTS.md");
    if !local.try_exists()? && !local.is_symlink() {
        files.push(local);
    }
    if let Some(edit) = q.get("edit") {
        let path = Path::new(edit["path"].as_str().ok_or("Missing path")?);
        if !files.iter().any(|file| file == path) {
            return Err("Instructions changed. Reopen AGENTS.md.".into());
        }
        save(
            path,
            edit["before"].as_str(),
            edit["text"].as_str().ok_or("Missing text")?,
        )?;
        return Ok(json!(true));
    }
    let (header, tail) = parts(
        if id.is_empty() {
            "(new)"
        } else {
            crate::agents::address(db, id)?
        },
        parent
            .as_deref()
            .map(|p| crate::agents::address(db, p))
            .transpose()?,
        &cwd,
        auto,
        &model,
        &super::meter::Meter::new(db, &model)?,
    )?;
    let mut entries = vec![];
    for path in files {
        let text = if path.try_exists()? {
            Some(read_editor_file(&path)?)
        } else {
            None
        };
        entries.push(json!({"path":path,"text":text}));
    }
    Ok(json!({"header":header,"files":entries,"tail":tail}))
}

fn save(path: &Path, before: Option<&str>, text: &str) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    if text.len() > MAX_EDIT_BYTES {
        return Err("AGENTS.md exceeds the 1 MiB editor limit".into());
    }
    static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITER.lock().unwrap();
    let target = if before.is_some() {
        fs::canonicalize(path)?
    } else {
        path.to_owned()
    };
    let temp = target.with_file_name(format!(".ply-{}", crate::id()));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        file.write_all(text.as_bytes())?;
        if let Some(old) = before {
            if read_editor_file(&target)? != old {
                return Err("File changed on disk. Copy your edits and reopen AGENTS.md.".into());
            }
            file.set_permissions(fs::metadata(&target)?.permissions())?;
            fs::rename(&temp, &target)?;
        } else {
            fs::hard_link(&temp, &target)?;
        }
        Ok(())
    })();
    let _ = fs::remove_file(temp);
    result
}
