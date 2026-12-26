//! Translate tmux's window/pane commands into the same queued requests as tab and pane.
use crate::{Connection, OptionalExtension, Result, Value, agents};

const HELP: &str = r#"Desktop (tmux-style, use agent IDs as pane targets; self = caller):
ply break-pane [-n NAME] [-s ID]  Move one agent into a new tab
ply join-pane [-h|-v] [-b] [-s ID] [-t ID]  Move source beside target (-h right, -v below, -b before)
ply new-window [-n NAME] [ID] | ply split-window [-h|-v] [-b] [-t ID] [ID]  Omit ID for blank
ply ui tabs [NAME]  List saved tabs and pending iPhone panes, optionally by exact name (case-insensitive).
ply ui tab [--title TITLE] [--layout grid|stack|row] [ID...]  Always creates a new visible tab. --title names it, never selects an existing tab.
ply ui open ID...  Show agents in the current tab.
ply ui split right|down [ID...] [--from ID]  Split beside an agent.
ply ui focus ID | ply ui close [ID]  Focus or close an existing pane.

Keep background work hidden. Only change the desktop for the user. For an existing tab, use a non-null agent
from ply ui tabs NAME with --from or -t, not the numeric pane ID. Negative pane IDs are temporary.
ply agent spawn -m MODEL -e EFFORT [--pane | --right | --down] [--from ID] PROMPT

Spawn placement never changes parentage. See ply agent spawn --help.
Find IDs with ply agent tree, ply agent list --all or ply agent search QUERY. Unique ID prefixes work.
-s source and -t target default to the caller. -h puts the source to the right, -v below (default).
-b reverses the order: -bh left, -bv above. Commands queue in order and preserve existing chats.

Examples (replace A, B and C with agent IDs):
  ply break-pane -s A -n DB      Move A to a new tab named DB
  ply join-pane -bh -s B -t A    Move B to the left of A
  ply join-pane -v -s C -t B     Move C below B
  ply ui tab self A B            Tile your chat with A and B in a new tab"#;

pub fn help() -> String {
    #[cfg(feature = "plugins")]
    return format!(
        "{HELP}\nply ui plugin NAME [--right|--down] [--from ID] | ply split-window [-h|-v] [-b] [-t ID] --plugin NAME"
    );
    #[cfg(not(feature = "plugins"))]
    HELP.into()
}

// Use the same read-only navigation snapshot as iOS, including phone-only
// splits. Never print the raw layout, plugin state or chat contents.
pub fn tabs(args: &[String]) -> Result<Value> {
    let filter = match args {
        [] => None,
        [name] if !name.starts_with('-') => Some(name),
        [flag, name] if flag == "--" => Some(name),
        _ => return Err("expected ply ui tabs [NAME]".into()),
    };
    let snapshot = crate::rpc(&serde_json::json!({
        "op":"desktop", "mobile_workspace":true, "usage":false, "indicators":[]
    }))?;
    let text = match snapshot.get("workspace") {
        Some(Value::String(text)) => text,
        Some(Value::Null) => return Ok(Value::Array(vec![])),
        _ => return Err("missing mobile workspace; update the Ply daemon".into()),
    };
    let titles: std::collections::HashMap<_, _> = snapshot["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s["id"].as_str()?, s["title"].as_str()?)))
        .collect();
    let state: Value = serde_json::from_str(text)?;
    let mut result = Vec::new();
    for (index, tab) in state["tabs"]
        .as_array()
        .ok_or("invalid workspace tabs")?
        .iter()
        .enumerate()
    {
        let name = tab[0].as_str().ok_or("invalid tab name")?;
        if filter.is_some_and(|wanted| !name.eq_ignore_ascii_case(wanted)) {
            continue;
        }
        let mut panes = Vec::new();
        let mut stack = vec![&tab[1]];
        while let Some(node) = stack.pop() {
            if let Some(split) = node.get("Split") {
                stack.push(&split["second"]);
                stack.push(&split["first"]);
                continue;
            }
            let id = node["Pane"].as_i64().ok_or("invalid tab layout")?;
            let pane = state["panes"]
                .get(id.to_string())
                .ok_or("missing workspace pane")?;
            let agent = pane["agent"]
                .as_str()
                .filter(|s| !s.is_empty() && is_chat_pane(pane));
            let title = agent.and_then(|id| titles.get(id));
            panes.push(
                serde_json::json!({"pane_id":id,"agent":agent,"title":title,"focused":tab[2]==id}),
            );
        }
        result
            .push(serde_json::json!({"name":name,"current":state["current"]==index,"panes":panes}));
    }
    Ok(Value::Array(result))
}

pub fn normalize(args: &mut Vec<String>) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        return Ok(());
    };
    let (window, existing) = match command.as_str() {
        "break-pane" => (true, true),
        "new-window" => (true, false),
        "join-pane" => (false, true),
        "split-window" => (false, false),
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
                #[cfg(feature = "plugins")]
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

// Project a pending split into the phone-only snapshot. An agent anchor also
// works while its own pane still has a temporary (negative) placement ID.
fn split_mobile(state: &mut Value, target: &Value, id: i64) -> bool {
    fn insert(tree: &mut Value, anchor: i64, id: i64) -> bool {
        if tree["Pane"] == anchor {
            *tree = serde_json::json!({"Split":{"horizontal":true,"ratio":0.5,
                "first":{"Pane":anchor},"second":{"Pane":id}}});
            return true;
        }
        let Some(split) = tree.get_mut("Split") else {
            return false;
        };
        ["first", "second"].iter().any(|key| {
            split
                .get_mut(*key)
                .is_some_and(|child| insert(child, anchor, id))
        })
    }
    let anchor = target.as_i64().or_else(|| {
        let agent = target.as_str()?;
        state["panes"]
            .as_object()?
            .iter()
            .find(|(_, pane)| pane["agent"] == agent)?
            .0
            .parse()
            .ok()
    });
    let (Some(anchor), Some(tabs)) = (anchor, state["tabs"].as_array_mut()) else {
        return false;
    };
    for tab in tabs {
        if tab.get_mut(1).is_some_and(|tree| insert(tree, anchor, id)) {
            tab[3] = false.into();
            return true;
        }
    }
    false
}

pub fn workspace(c: &mut Connection, mobile: bool) -> Result<Value> {
    let tx = c.transaction()?;
    let saved: Option<String> = tx
        .query_row("SELECT state FROM workspace WHERE id=1", [], |r| r.get(0))
        .optional()?;
    if !mobile {
        return Ok(saved.into());
    }
    let mut stmt = tx.prepare_cached("SELECT p.seq, p.data, a.title FROM placements p LEFT JOIN agents a
        ON a.id=json_extract(p.data,'$.agents[0]') WHERE json_type(p.data,'$.mobile_tab') IS NOT NULL
        AND (a.id IS NOT NULL OR json_array_length(p.data,'$.agents')=0) ORDER BY p.seq")?;
    let mut pending = stmt.query([])?;
    let mut layout = None;
    // The Mac saves the real pane IDs and acknowledges placements in one transaction.
    while let Some(row) = pending.next()? {
        if layout.is_none() {
            layout = Some(match &saved {
                Some(text) => serde_json::from_str(text)?,
                None => serde_json::json!({"tabs":[],"panes":{},"current":0}),
            });
        }
        let state = layout.as_mut().unwrap();
        let data: Value = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        if let Some(pane) = data["mobile_tab"]["rename"].as_i64() {
            for tab in state["tabs"].as_array_mut().into_iter().flatten() {
                if tab.get(1).is_some_and(|tree| contains(tree, pane)) {
                    tab[0] = data["title"].clone();
                }
            }
            continue;
        }
        if let Some(agent) = data["mobile_tab"]["close"].as_str() {
            close_mobile(state, agent);
            continue;
        }
        let agent = &data["agents"][0];
        if data["mobile_tab"]["reopen"].is_string()
            && state["panes"]
                .as_object()
                .is_some_and(|panes| panes.values().any(|p| p["agent"] == *agent))
        {
            continue;
        }
        let clear = &data["mobile_tab"]["clear"];
        if clear.is_string() {
            let panes = state["panes"]
                .as_object_mut()
                .ok_or("invalid workspace panes")?;
            if agent.is_null() {
                if let Some(pane) = panes
                    .values_mut()
                    .find(|p| p["agent"] == *clear && is_chat_pane(p))
                    .and_then(Value::as_object_mut)
                {
                    pane.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "cwd" | "project" | "pane_cwd" | "model" | "effort"
                        )
                    });
                    pane.insert("agent".into(), "".into());
                    pane.insert("cleared".into(), clear.clone());
                }
                continue;
            }
            if let Some(pane) = panes.values_mut().find(|p| {
                p["cleared"] == *clear
                    && p["agent"] == ""
                    && p["draft"].as_str().is_none_or(str::is_empty)
                    && p["files"].as_array().is_none_or(Vec::is_empty)
                    && is_chat_pane(p)
            }) {
                pane["agent"] = agent.clone();
                continue;
            }
        }
        if let Some(id) = data["mobile_tab"].as_u64()
            && let Some(pane) = state["panes"].get_mut(id.to_string())
            && pane["agent"] == ""
            && pane["pane_cwd"]
                .as_str()
                .unwrap_or_else(|| pane["cwd"].as_str().unwrap_or_default())
                == data["cwd"]
            && pane["draft"].as_str().is_none_or(str::is_empty)
            && pane["files"].as_array().is_none_or(Vec::is_empty)
            && is_chat_pane(pane)
        {
            pane["agent"] = agent.clone();
            continue;
        }
        let id = -row.get::<_, i64>(0)?;
        let title: String = row.get(2)?;
        state["panes"][id.to_string()] =
            serde_json::json!({"agent":agent,"cwd":data["cwd"],"project":data["project"]});
        if let Some(split) = data["mobile_tab"].get("split")
            && split_mobile(state, split, id)
        {
            continue;
        }
        state["tabs"]
            .as_array_mut()
            .ok_or("invalid workspace tabs")?
            .push(serde_json::json!([title,{"Pane":id},id,false]));
    }
    Ok(match layout {
        Some(state) => state.to_string().into(),
        None => saved.into(),
    })
}

fn contains(node: &Value, id: i64) -> bool {
    match node.get("Split") {
        Some(split) => contains(&split["first"], id) || contains(&split["second"], id),
        None => node["Pane"].as_i64() == Some(id),
    }
}

// Hide a chat the phone closed, collapsing its split like the desktop does.
fn close_mobile(state: &mut Value, agent: &str) {
    fn prune(node: &mut Value, id: i64) -> bool {
        let Some(split) = node.get_mut("Split") else {
            return node["Pane"] == id;
        };
        let rest = if prune(&mut split["first"], id) {
            split["second"].take()
        } else if prune(&mut split["second"], id) {
            split["first"].take()
        } else {
            return false;
        };
        *node = rest;
        false
    }
    fn first(node: &Value) -> &Value {
        node.get("Split")
            .map_or(&node["Pane"], |split| first(&split["first"]))
    }
    let Some(panes) = state["panes"].as_object_mut() else {
        return;
    };
    let Some(key) = panes
        .iter()
        .find(|(_, p)| p["agent"] == agent && is_chat_pane(p))
        .map(|(key, _)| key.clone())
    else {
        return;
    };
    panes.remove(&key);
    let (Ok(id), Some(tabs)) = (key.parse::<i64>(), state["tabs"].as_array_mut()) else {
        return;
    };
    let Some(index) = tabs.iter().position(|tab| contains(&tab[1], id)) else {
        return;
    };
    if prune(&mut tabs[index][1], id) {
        tabs.remove(index);
        let last = tabs.len().saturating_sub(1) as u64;
        let current = state["current"].as_u64().unwrap_or_default();
        state["current"] = (current - u64::from((index as u64) < current))
            .min(last)
            .into();
    } else if tabs[index][2] == id {
        tabs[index][2] = first(&tabs[index][1]).clone();
        tabs[index][3] = false.into();
    }
}

/// Close a chat from the phone. The host owns the countdown, so this works
/// with no desktop connected; the desktop drops the pane when it next polls.
pub fn close_chat(c: &Connection, agent: &str, token: &str) -> Result<Value> {
    crate::lifetime::close(c, agent)?;
    let data = serde_json::json!({"mobile_tab":{"close":agent,"token":token},"agents":[]});
    let queued = agents::enqueue_placement(c, data)?;
    Ok(serde_json::json!({"queued":queued}))
}

/// Undo a phone close by its token. Without one, a message to the chat undoes
/// any close the desktop hasn't saved yet.
pub fn reopen_chat(c: &Connection, agent: &str, token: Option<&str>) -> Result<Value> {
    let pending = c
        .prepare_cached(
            "DELETE FROM placements WHERE json_extract(data,'$.mobile_tab.close')=?1
             AND (?2 IS NULL OR json_extract(data,'$.mobile_tab.token')=?2)
             RETURNING json_extract(data,'$.mobile_tab.token')",
        )?
        .query_map((agent, token), |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let Some(token) = token.or(pending.last().map(String::as_str)) else {
        return Ok(Value::Null);
    };
    crate::lifetime::reopen(c, agent)?;
    // A desktop may have applied the close already. It restores that pane by
    // token, opens a new tab after a restart, or ignores this if still open.
    let cwd: String = c.query_row("SELECT cwd FROM agents WHERE id=?", [agent], |r| r.get(0))?;
    let data = serde_json::json!({"mobile_tab":{"reopen":token},"agents":[agent],
        "tab":"New tab","cwd":cwd,"project":false});
    let queued = agents::enqueue_placement(c, data)?;
    Ok(serde_json::json!({"queued":queued}))
}

/// Queue a phone rename for the desktop tab holding `pane`. Solo chat tabs
/// follow their session title, so the phone renames the session instead.
pub fn rename_tab(c: &Connection, q: &Value) -> Result<Value> {
    let pane = q["pane"].as_u64().ok_or("expected a saved desktop pane")?;
    let title = q["title"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.chars().count() <= 200 && !t.chars().any(char::is_control))
        .ok_or("invalid tab title")?;
    let data = serde_json::json!({"mobile_tab":{"rename":pane},"title":title,"agents":[]});
    let queued = agents::enqueue_placement(c, data)?;
    Ok(serde_json::json!({"queued":queued}))
}

fn is_chat_pane(pane: &Value) -> bool {
    [
        "job",
        "dashboard",
        "file",
        "instructions",
        "plugin",
        "import_source",
    ]
    .iter()
    .all(|key| pane[*key].is_null())
}

// Only the navigation fields the phone decodes, never drafts, attachments or scroll state.
const MOBILE_PANE: [&str; 12] = [
    "agent",
    "cwd",
    "project",
    "model",
    "effort",
    "pane_cwd",
    "job",
    "dashboard",
    "file",
    "import_source",
    "plugin",
    "instructions",
];

pub fn mobile(c: &mut Connection) -> Result<(Value, Value, Value)> {
    let mut opened = serde_json::Map::new();
    let Some(text) = workspace(c, true)?.as_str().map(str::to_owned) else {
        return Ok((Value::Null, Value::Null, opened.into()));
    };
    let mut layout: Value = serde_json::from_str(&text)?;
    for pane in layout["panes"]
        .as_object_mut()
        .into_iter()
        .flat_map(|p| p.values_mut())
    {
        let chat = is_chat_pane(pane);
        let Some(fields) = pane.as_object_mut() else {
            continue;
        };
        fields.retain(|key, _| MOBILE_PANE.contains(&key.as_str()));
        if chat
            && let Some(agent) = fields
                .get("agent")
                .and_then(Value::as_str)
                .filter(|a| !a.is_empty())
        {
            opened.insert(agent.into(), i64::MAX.into());
        }
    }
    let layout = layout.to_string();
    let hash = layout.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    Ok((layout.into(), format!("{hash:016x}").into(), opened.into()))
}

// A v1 desktop advertises its capabilities on polls. Newer clients also
// include them on saves, which may use a fresh bridge after reconnecting.
#[derive(Default)]
pub(crate) struct Capabilities {
    dashboards: bool,
    plugins: bool,
    clears: bool,
    renames: bool,
    closes: bool,
}

impl Capabilities {
    pub fn from_request(req: &Value) -> Self {
        Self {
            dashboards: req["dashboard_version"] == 1,
            plugins: cfg!(feature = "plugins") && req["plugin_version"] == 1,
            clears: req["clear_version"] == 1,
            renames: req["rename_version"] == 1,
            closes: req["close_version"] == 1,
        }
    }

    pub fn pending(&self, db: &Connection, after: i64) -> Result<Value> {
        // Filter before LIMIT: even a full page of unsupported plugins must
        // not block a normal split, tab, or dashboard.
        let mut pending = agents::rows(
            db,
            "SELECT seq,data FROM placements WHERE seq>? AND (? OR json_type(data,'$.plugin') IS NULL)
             AND (? OR json_type(data,'$.mobile_tab.clear') IS NULL OR json_array_length(data,'$.agents')>0)
             AND (? OR json_type(data,'$.mobile_tab.rename') IS NULL)
             AND (? OR json_type(data,'$.mobile_tab.close') IS NULL)
             ORDER BY seq LIMIT 64",
            (
                after,
                self.plugins,
                self.clears,
                self.renames,
                self.closes,
            ),
        )?;
        if !self.dashboards
            && let Some(items) = pending.as_array_mut()
            && let Some(i) = items
                .iter()
                .position(|p| p["data"]["dashboard"].is_string())
        {
            items.truncate(i);
        }
        Ok(pending)
    }

    pub fn acknowledge(&self, tx: &rusqlite::Transaction<'_>, req: &Value, seq: i64) -> Result<()> {
        let plugins = if req.get("plugin_version").is_some() {
            Self::from_request(req).plugins
        } else {
            self.plugins
        };
        if !plugins {
            carry(tx, seq, "$.plugin")?;
        }
        if !self.closes && !Self::from_request(req).closes {
            carry(tx, seq, "$.mobile_tab.close")?;
        }
        tx.execute("DELETE FROM placements WHERE seq<=?", [seq])?;
        Ok(())
    }
}

// Legacy acknowledgements are cumulative. If one crosses a skipped request,
// move all pending ones of that kind past the saved cursor atomically, keeping
// their order even across interleaved tabs or page breaks.
fn carry(tx: &rusqlite::Transaction<'_>, seq: i64, path: &str) -> Result<()> {
    let last: Option<i64> = tx
        .query_row(
            "SELECT max(seq) FROM placements WHERE json_type(data,?)='text' HAVING min(seq)<=?",
            (path, seq),
            |r| r.get(0),
        )
        .optional()?;
    if let Some(last) = last {
        tx.execute(
            "INSERT INTO placements(data) SELECT data FROM placements
             WHERE json_type(data,?)='text' ORDER BY seq",
            [path],
        )?;
        tx.execute(
            "DELETE FROM placements WHERE seq<=? AND json_type(data,?)='text'",
            (last, path),
        )?;
    }
    Ok(())
}
