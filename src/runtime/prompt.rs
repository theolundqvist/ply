use crate::{Result, home};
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
Lead with what changed or needs attention. Use **bold** for key results, `code` for commands and identifiers, and *italics* sparingly for emphasis.\n";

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

pub(super) fn system(
    agent: &str,
    parent: Option<&str>,
    cwd: &Path,
    title_auto: bool,
    model: &str,
    meter: &super::meter::Meter,
) -> Result<String> {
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
    let mut skills = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut instructions = |dir: &Path| -> Result<()> {
        let file = dir.join("AGENTS.md");
        if file.try_exists()? && seen.insert(fs::canonicalize(&file)?) {
            writeln!(
                text,
                "\n{}:\n{}",
                file.display(),
                fs::read_to_string(&file)?
            )?;
        }
        Ok(())
    };
    if let Some(user) = env::var_os("HOME") {
        let root = Path::new(&user);
        instructions(&root.join(".config"))?;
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
        instructions(dir)?;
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
    Ok(text)
}
