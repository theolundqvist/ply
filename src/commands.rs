use crate::{
    Connection, Result, Value, agents, id, json,
    registry::{COMMANDS, Command, HOST, HostCommand},
};
use std::{
    fmt::Write,
    sync::{Mutex, mpsc},
    time::Duration,
};

pub const SPAWN_HELP: &str = "ply agent spawn -m MODEL -e EFFORT [--title TITLE] [--cwd DIR] [--root] [--notify] [--image FILE]
          [--pane | --right | --down] [--from ID] [--] [PROMPT]

Returns an ID and stays hidden. Visibility is separate from parentage.
From an agent: starts a background subagent. Every completion reports back automatically. --root creates an independent root; add --notify for its next completion.
From a terminal: starts an independent root. Model and effort are optional.
Show it with --pane, or split with --right or --down. --from ID selects the split target.

Example: ply agent spawn -m astra -e high -- 'Review the changes.'";

pub const NOTIFY_HELP: &str = "ply ui notify [\"Short reason\"]   Ping this chat. One line, max 100 characters. Visible on lock screens and sent to Apple for iOS. Omit for a generic ping.
Only for a running top-level agent when the user requested a ping or must act now. Explain why in chat first.
Once per turn, at most once per chat and three total per five minutes. Subject to device settings and focus; not a delivery receipt.";

pub const VIEW_HELP: &str = "ply ui view  Print region (before/visible/after), sequence, role, text and links separated by tabs.
Only visible rows are on screen. For published Markdown anywhere in this chat use ply reply read SEQ...";

pub fn view(db: &Connection, caller: Option<&str>, args: &[String]) -> Result<Value> {
    if !args.is_empty() {
        return Err(VIEW_HELP.into());
    }
    let agent = agents::resolve(db, caller.ok_or("Run this command from a Ply agent")?)?;
    let mut answer = dispatch(json!({"view":true,"target":agent}))?;
    if let Some(reason) = answer["result"]["error"].as_str() {
        return Err(reason.to_owned().into());
    }
    Ok(answer["result"].take())
}

const GROUPS: &[(&str, &str)] = &[
    ("agent", "sessions, messages and original history"),
    ("job", "background processes and terminals"),
    ("schedule", "one-time and recurring prompts"),
    ("reply", "published chat replies"),
    ("context", "private model input"),
    ("ui", "desktop and current viewport"),
    (
        "file",
        "inspect privately, display to the user or ask for private input",
    ),
    ("mcp", "live external tools; only call executes one"),
];

pub fn group(name: &str) -> bool {
    GROUPS.iter().any(|&(g, _)| g == name)
}

pub fn command(group: Option<&str>, verb: &str) -> Option<&'static HostCommand> {
    HOST.iter().find(|cmd| {
        let path = cmd.name.strip_prefix("ply ").unwrap();
        match path.split_once(' ') {
            Some((name, sub)) => group == Some(name) && sub == verb,
            None => group.is_none() && path == verb,
        }
    })
}

fn host_commands(scope: Option<&str>) -> impl Iterator<Item = &'static HostCommand> {
    HOST.iter().filter(move |cmd| {
        let Some(scope) = scope else { return true };
        let name = cmd.name.split_ascii_whitespace().nth(1).unwrap();
        name == scope || scope == "host" && !group(name)
    })
}

fn overview() -> Value {
    let mut out = String::from("ply GROUP VERB [ARGS]\n");
    for &(name, meaning) in GROUPS {
        let _ = write!(out, "\n  {name:9}");
        for cmd in host_commands(Some(name)) {
            let _ = write!(out, " {}", cmd.name.rsplit_once(' ').unwrap().1);
        }
        let _ = write!(out, "  · {meaning}");
    }
    out.push_str(
        "\n\nply GROUP --help · ply GROUP VERB --help · ply help host\n\
         ply --help \"session usage\" · ply help --all  (local commands and desktop actions)",
    );
    out.into()
}

pub fn help(scope: Option<&str>, options: &[String]) -> Result<Value> {
    let mut query = match options {
        [] if scope.is_none() => return Ok(overview()),
        [] => String::new(),
        [flag] if flag == "--all" => String::new(),
        [first, ..] if !first.starts_with('-') => {
            let query = options.join(" ");
            if query.trim().is_empty() {
                return Err("Expected a non-empty help query".into());
            }
            query
        }
        _ => return Err("Expected ply --help [GROUP] [QUERY | --all]".into()),
    };
    query.make_ascii_lowercase();
    let mut out = String::new();
    let mut text = String::new();
    let mut line = |args: std::fmt::Arguments<'_>| {
        let start = out.len();
        let _ = out.write_fmt(args);
        if !query.is_empty() {
            text.clear();
            text.push_str(&out[start..]);
            text.make_ascii_lowercase();
            if query.split_whitespace().any(|term| !text.contains(term)) {
                out.truncate(start);
                return;
            }
        }
        out.push('\n');
    };
    for cmd in host_commands(scope) {
        line(format_args!("{} {}", cmd.name, cmd.usage));
    }
    if !options.is_empty() && matches!(scope, None | Some("ui")) {
        for action in COMMANDS {
            let name = action.name();
            let name = if name == "help" { "-- help" } else { &name };
            let confirmation = if action.confirm_remote() {
                " [confirmation required]"
            } else {
                ""
            };
            line(format_args!(
                "ply ui run {name}  {}{confirmation}",
                action.label
            ));
        }
    } else if options.is_empty() {
        match scope {
            Some("agent") => out.push_str(
                "Models: astra sol opus sonnet fable neon. Effort: auto low medium high xhigh. Use -- before literal arguments.\n",
            ),
            Some("context") => out.push_str(
                "Find bulky output: ply context list --origin tool --largest 10. Estimates count text and shell commands (~4 bytes/token), not images. Drop/restore affect whole tool exchanges. Use IDs or inclusive A..B ranges.\n",
            ),
            Some("reply") => out.push_str("Use event sequence numbers or inclusive A..B ranges for reads.\n"),
            Some("ui") => out.push_str("Find desktop actions with ply ui --help QUERY.\n"),
            _ => {}
        }
    }
    if out.is_empty() {
        return Ok("No matching local commands.".into());
    }
    out.pop();
    Ok(out.into())
}

// Unlike durable layout changes, interactive commands must never replay on
// reconnect. Only one desktop can claim a request; its reply wakes the CLI.
struct Pending {
    id: String,
    request: Option<Value>,
    reply: mpsc::Sender<Value>,
}
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

pub fn run(db: &Connection, caller: Option<&str>, args: &[String]) -> Result<Value> {
    let args = agents::Args::parse(args)?;
    if args.flags.keys().any(|key| key != "agent") {
        return Err("Expected ply ui run [--agent ID] NAME".into());
    }
    let name = args.words.join(" ");
    let command = if name == "focus" {
        if args.get("agent").is_none() {
            return Err("Expected ply ui focus ID".into());
        }
        "focus"
    } else {
        Command::find(&name)
            .ok_or("unknown desktop action; search with ply ui --help QUERY")?
            .id
    };
    let target = args
        .get("agent")
        .or(caller)
        .map(|id| agents::resolve(db, id))
        .transpose()?;
    dispatch(json!({"command":command,"target":target}))
}

pub fn dispatch(mut request: Value) -> Result<Value> {
    let id = id();
    request["id"] = id.clone().into();
    let (reply, rx) = mpsc::channel();
    {
        let mut pending = PENDING.lock().unwrap();
        if pending.is_some() {
            return Err("another desktop command is pending".into());
        }
        *pending = Some(Pending {
            id,
            request: Some(request),
            reply,
        });
    }
    let result = rx.recv_timeout(Duration::from_secs(8));
    let mut pending = PENDING.lock().unwrap();
    let active = pending.take().unwrap();
    let response = result.or_else(|_| rx.try_recv()).map_err(|_| {
        if active.request.is_some() {
            "no compatible desktop responded; open or update Ply"
        } else {
            "desktop response lost; check the desktop before retrying"
        }
    })?;
    if let Some(error) = response["error"].as_str() {
        return Err(error.to_owned().into());
    }
    Ok(response)
}

pub fn claim() -> Option<Value> {
    PENDING.lock().unwrap().as_mut()?.request.take()
}

pub fn finish(reply: &Value) -> Result<Value> {
    if let Some(pending) = PENDING.lock().unwrap().as_ref()
        && pending.request.is_none()
        && reply["id"] == pending.id
    {
        let _ = pending.reply.send(reply.clone());
    }
    Ok(Value::Null)
}
