use crate::{
    Connection, Result, Value, agents, id, json,
    registry::{Command, Entry, HOST, all},
};
use std::{
    sync::{Mutex, mpsc},
    time::Duration,
};

pub fn help() -> Value {
    let mut lines: Vec<_> = HOST
        .iter()
        .map(|h| format!("{} {}", h.name, h.usage).trim_end().to_owned())
        .collect();
    lines.push("Models: neon astra sol fable opus. Effort: auto low medium high xhigh. Use -- before literal arguments.".into());
    lines.push("Board: vb read CHANNEL | vb post CHANNEL TEXT | vb reply THREAD TEXT".into());
    lines.join("\n").into()
}

pub fn list(query: &[String]) -> Value {
    let query = query.join(" ").to_lowercase();
    let matches = |s: &str| {
        let text = s.to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    };
    Value::Array(all().map(|entry| match entry {
        Entry::Desktop(c) => json!({"command":format!("agent command {}",c.name()),"label":c.label,"confirmation":c.confirm_remote()}),
        Entry::Host(c) => json!({"command":c.name,"usage":c.usage}),
    }).filter(|row| matches(&format!("{} {} {}",row["command"],row["label"],row["usage"]))).collect())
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
        return Err("expected agent command [--agent ID] NAME".into());
    }
    let name = args.words.join(" ");
    let command =
        Command::find(&name).ok_or("unknown desktop action; search with agent commands QUERY")?;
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
