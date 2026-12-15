//! Translate tmux's window/pane commands into the same queued requests as tab and pane.
use crate::Result;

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
        if matches!(arg.as_str(), "-s" | "-t" | "-n" | "--key") {
            let value = iter
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            let flag = match arg.as_str() {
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
