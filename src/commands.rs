use crate::{
    Connection, Result, Value, agents, id, json,
    registry::{COMMANDS, Command, HOST},
};
use std::{
    sync::{Mutex, mpsc},
    time::Duration,
};

pub const SPAWN_HELP: &str =
    "ply spawn -m MODEL -e EFFORT [--title TITLE] [--cwd DIR] [--root] [--notify]
            [--pane | --right | --down] [--from ID] [PROMPT]

Spawn returns immediately. From an agent, the default is a background subagent
in the caller’s tree. Killing the parent also kills its subagents.
  --notify  Notify the calling agent when the work finishes.
  --root    Create an independent root with no parent. The caller remains its creator.
            The legacy --detach alias also means --root.
Outside an agent, spawn creates a root by default and -m and -e are optional.

Desktop placement is separate from parentage. All CLI spawns stay hidden by default, including roots.
Only request a pane when the user wants to see the work. --cwd selects a directory, not a tab.
  --pane             Request a desktop pane for the agent.
  --right | --down   Split beside or below the caller’s pane.
  --from ID          Anchor that split to another pane without changing the parent.

Example: ply spawn -m astra -e high --notify 'Review the changes.'";

pub const NOTIFY_HELP: &str = "ply notify [\"Short reason\"]   Ping this chat. One line, max 100 characters. Visible on lock screens and sent to Apple for iOS. Omit for a generic ping.
Only for a running top-level agent when the user requested a ping or must act now. Explain why in chat first.
Once per turn, at most once per chat and three total per five minutes. Subject to device settings and focus; not a delivery receipt.";

pub const VIEW_HELP: &str = "ply view                Print region (before/visible/after), sequence, role, text and links separated by tabs
ply revise SEQ          Read the current Markdown and earlier versions
ply revise SEQ OLD NEW  Replace a unique exact string in your own displayed reply
ply fold SEQ...         Collapse your own earlier replies; they remain expandable
ply unfold SEQ...       Restore the expanded presentation
Use message sequence numbers from ply view. Edits preserve the original conversation and model context.";

pub fn presentation(
    db: &mut Connection,
    caller: Option<&str>,
    op: &str,
    args: &[String],
) -> Result<Value> {
    use crate::desktop::revisions;
    let agent = agents::resolve(db, caller.ok_or("Run this command from a Ply agent")?)?;
    match (op, args) {
        ("view", []) => {
            let mut answer = dispatch(json!({"view":true,"target":agent}))?;
            if let Some(reason) = answer["result"]["error"].as_str() {
                return Err(reason.to_owned().into());
            }
            Ok(answer["result"].take())
        }
        ("revise", [seq]) => {
            revisions::history(db, &json!({"agent":agent,"seq":seq.parse::<i64>()?}))
        }
        ("revise", [_, _, _]) => revisions::revise(db, &agent, args),
        ("fold" | "unfold", [_, ..]) => revisions::fold(db, &agent, args, op == "fold"),
        _ => Err(VIEW_HELP.into()),
    }
}

pub const UI_HELP: &str = "ply ui commands [QUERY]   List desktop actions without opening anything
ply ui [--agent ID] NAME  Run an action on the user’s screen (connected desktop required)
Target the caller’s pane, or the focused pane outside an agent. --agent selects another pane.
Example: ply ui session-usage opens a panel. For usage data only, use ply usage [ID].";

pub fn help() -> Value {
    let mut lines: Vec<_> = HOST
        .iter()
        .map(|h| format!("{} {}", h.name, h.usage).trim_end().to_owned())
        .collect();
    lines.push("Models: neon astra sol fable opus. Effort: auto low medium high xhigh. Use -- before literal arguments.".into());
    lines.push("Board: vb read CHANNEL | vb post CHANNEL TEXT | vb reply THREAD TEXT".into());
    lines.join("\n").into()
}

pub fn list(query: &[String], desktop: Option<&str>) -> Value {
    let query = query.join(" ").to_lowercase();
    let matches = |s: &str| {
        if query.is_empty() {
            return true;
        }
        let text = s.to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    };
    if let Some(prefix) = desktop {
        COMMANDS
            .iter()
            .filter_map(|c| {
                // `help` alone prints CLI usage rather than opening the command palette.
                let name = c.name();
                let name = if name == "help" { "-- help" } else { &name };
                let command = format!("{prefix} {name}");
                matches(&format!("{command} {}", c.label)).then(
                    || json!({"command":command,"label":c.label,"confirmation":c.confirm_remote()}),
                )
            })
            .collect()
    } else {
        HOST.iter()
            .filter(|c| matches(&format!("{} {}", c.name, c.usage)))
            .map(|c| json!({"command":c.name,"usage":c.usage}))
            .collect()
    }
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
        return Err(UI_HELP.into());
    }
    let name = args.words.join(" ");
    let command =
        Command::find(&name).ok_or("unknown desktop action; search with ply ui commands QUERY")?;
    let target = args
        .get("agent")
        .or(caller)
        .map(|id| agents::resolve(db, id))
        .transpose()?;
    dispatch(json!({"command":command.id,"target":target}))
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
