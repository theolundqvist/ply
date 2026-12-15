//! Translate tmux's window/pane commands into the same queued requests as tab and pane.
use crate::Result;

pub const HELP: &str = r#"Desktop (tmux-style, use agent IDs as pane targets; self = caller):
agent break-pane [-n NAME] [-s ID]  Move one agent into a new tab
agent join-pane [-h|-v] [-b] [-s ID] [-t ID]  Move source beside target (-h right, -v below, -b before)
agent new-window [-n NAME] [ID] | agent split-window [-h|-v] [-b] [-t ID] [ID]  Omit ID for blank
agent plugin NAME [--right|--down] [--from ID] | agent split-window [-h|-v] [-b] [-t ID] --plugin NAME
agent tab [--title TITLE] [ID...] | agent pane ID...  Tile selected agents in a new or current tab
agent spawn -m MODEL -e EFFORT [--pane | --right | --down] [--from ID] PROMPT

Find IDs with agent tree, agent list --all or agent search QUERY. Unique ID prefixes work.
-s source and -t target default to the caller. -h puts the source to the right, -v below (default).
-b reverses the order: -bh left, -bv above. Commands queue in order and preserve existing chats.

Examples (replace A, B and C with agent IDs):
  agent break-pane -s A -n DB      Move A to a new tab named DB
  agent join-pane -bh -s B -t A    Move B to the left of A
  agent join-pane -v -s C -t B     Move C below B
  agent tab self A B               Tile your chat with A and B in a new tab"#;

pub fn normalize(args: &mut Vec<String>) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        return Ok(());
    };
    let (window, existing) = match command.as_str() {
        "break-pane" | "breakp" => (true, true),
        "new-window" | "neww" => (true, false),
        "join-pane" | "joinp" => (false, true),
        "split-window" | "splitw" => (false, false),
        _ => return Ok(()),
    };
    let mut out = vec![String::from(if window { "tab" } else { "pane" })];
    let mut source = None;
    let mut axis = None;
    let mut before = false;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if matches!(arg.as_str(), "-s" | "-t" | "-n" | "--key" | "--plugin") {
            let value = iter
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            let flag = match arg.as_str() {
                "--plugin" if !window && !existing && source.is_none() => {
                    out[0] = "plugin".into();
                    source = Some(value);
                    continue;
                }
                "-s" if existing && source.is_none() => {
                    source = Some(value);
                    continue;
                }
                "-t" if !window => "--from",
                "-n" if window => "--title",
                "--key" => "--key",
                _ => return Err(format!("unexpected {arg} for {command}").into()),
            };
            out.extend([flag.into(), value.clone()]);
        } else if !window && let Some(flags) = arg.strip_prefix('-').filter(|s| !s.is_empty()) {
            for flag in flags.chars() {
                match flag {
                    'h' | 'v' if axis.is_none() => axis = Some(flag),
                    'b' => before = true,
                    _ => return Err(format!("unexpected -{flag}; use [-h|-v] [-b]").into()),
                }
            }
        } else if !existing && source.is_none() && !arg.starts_with('-') {
            source = Some(arg);
        } else {
            return Err(format!("unexpected argument for {command}: {arg}").into());
        }
    }
    if !window {
        out.push(
            match (axis == Some('h'), before) {
                (true, false) => "--right",
                (true, true) => "--left",
                (false, false) => "--down",
                (false, true) => "--up",
            }
            .into(),
        );
    }
    if let Some(id) = source {
        out.extend(["--".into(), id.clone()]);
    } else if existing {
        out.push("self".into());
    }
    *args = out;
    Ok(())
}
