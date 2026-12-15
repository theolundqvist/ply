use crate::{Result, home};
use std::{
    collections::{BTreeMap, HashSet},
    env,
    fmt::Write,
    fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
};

const COMMANDS: &str = "Bash commands start fresh here (-eo pipefail; separate stdout/stderr, timeout seconds, 0 unlimited). A shell call takes {commands:[{command,timeout}],parallel:false}; sequential stops on failure, parallel runs independent commands. Multiple calls per step work. For persistent processes: job run 'COMMAND' or job pty; job list [--all|--by ID], logs, input, wait, stop, detach.\n\
context list, read [ID...], drop ID..., replace ID TEXT, restore ID..., meter. IDs or A..B. Drop/restore group whole tool exchanges. No automatic pruning. display FILE... publishes artifacts and returns images. For a human-only comparison: display --table '[[\"Case\",\"Before\",\"After\"],[\"Home\",{\"file\":\"a.png\"},{\"file\":\"b.png\"}]]'.\n\
agent list [--all|--by ID], search QUERY, tree [ID], show ID, logs ID, spawn -m MODEL -e EFFORT [--title TITLE] [--notify] [--pane | --right | --down] [--from ID] PROMPT. Find relevant session IDs with agent tree, list --all or search. agent tab ID... moves only those sessions to a new tab; agent split right|down ID [--from ID] splits the caller or another agent; agent pane ID... tiles in your tab. self means you. agent tab --layout '((A / B) | M1) / ((C / D) | M2)' stacks two groups, workers left of each main (replace letters with IDs; | side by side, / stacked). For this chat with selected workers: agent tab --layout grid self ID... . agent send ID TEXT [--steer|--interrupt], wait ID, watch ID, status TEXT, schedule --cron EXPR --agent ID PROMPT, automations [--all|--by ID]. Models: provider/model[/version] or astra sol opus fable neon; effort: auto low medium high xhigh. agent --help for syntax. Board: vb read CHANNEL, vb post CHANNEL TEXT, vb reply THREAD TEXT. mcp lists services; mcp SERVICE lists tools; mcp SERVICE TOOL --help or JSON.\n";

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

pub(super) fn system(agent: &str, cwd: &Path, title_auto: bool, model: &str) -> Result<String> {
    let mut text = format!(
        "You are Plywake agent {agent}. Working directory: {}.\n{COMMANDS}",
        cwd.display()
    );
    if let Some((window, pricing)) = super::meter::catalog(model) {
        writeln!(
            text,
            "Your active route ({model}, {window} tokens): {pricing}."
        )?;
    }
    text.push_str("Preserve cached history while there is room. Check context meter before editing: uncached input includes cache writes, and changing an early message can force the whole suffix to be processed again. Trim for a concrete space or relevance need.\n");
    if title_auto {
        text.push_str("On your first step set your tab title with agent title --auto 'SEARCH INDEX' (example). Choose 1–2 uppercase words naming the durable subsystem, not the task or opening words. No punctuation.\n");
    }
    if crate::provider::acp_profile(model).is_some() {
        text.push_str("You were launched by Plywake. Use only its shell and CLI tools. From the host shell run plywake shell '{\"commands\":[{\"command\":\"pwd\",\"timeout\":0}],\"parallel\":false}' for Bash batches. AGY owns this session: context edits take effect on the next Plywake turn in a fresh AGY session. display publishes to the user; its output gives the saved paths.\n");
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
            ".plywake/skills",
        ] {
            discover(&dir.join(root), &mut skills)?;
        }
    }
    if !skills.is_empty() {
        text.push_str("\nAvailable skills (read SKILL.md with Bash):\n");
        for (name, path) in skills {
            writeln!(text, "{name}: {} — {}", path.display(), describe(&path)?)?;
        }
    }
    Ok(text)
}
