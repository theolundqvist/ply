//! Translate tmux's window/pane commands into the same queued requests as tab and pane.
use crate::{Connection, OptionalExtension, Result, Value, agents};

const HELP: &str = r#"Desktop (tmux-style, use agent IDs as pane targets; self = caller):
ply break-pane [-n NAME] [-s ID]  Move one agent into a new tab
ply join-pane [-h|-v] [-b] [-s ID] [-t ID]  Move source beside target (-h right, -v below, -b before)
ply new-window [-n NAME] [ID] | ply split-window [-h|-v] [-b] [-t ID] [ID]  Omit ID for blank
ply tab [--title TITLE] [ID...]  Always creates a new visible tab. --title names it, never selects an existing tab.
ply pane ID...  Show agents in the current tab.

Keep background work hidden. Only change the desktop for the user. For an existing tab, target a pane by ID.
ply spawn -m MODEL -e EFFORT [--pane | --right | --down] [--from ID] PROMPT

Spawn placement never changes parentage. See ply spawn --help.
Find IDs with ply tree, ply list --all or ply search QUERY. Unique ID prefixes work.
-s source and -t target default to the caller. -h puts the source to the right, -v below (default).
-b reverses the order: -bh left, -bv above. Commands queue in order and preserve existing chats.

Examples (replace A, B and C with agent IDs):
  ply break-pane -s A -n DB      Move A to a new tab named DB
  ply join-pane -bh -s B -t A    Move B to the left of A
  ply join-pane -v -s C -t B     Move C below B
  ply tab self A B               Tile your chat with A and B in a new tab"#;

pub fn help() -> String {
    #[cfg(feature = "plugins")]
    return format!(
        "{HELP}\nply plugin NAME [--right|--down] [--from ID] | ply split-window [-h|-v] [-b] [-t ID] --plugin NAME"
    );
    #[cfg(not(feature = "plugins"))]
    HELP.into()
}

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
        let agent = &data["agents"][0];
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
}

impl Capabilities {
    pub fn from_request(req: &Value) -> Self {
        Self {
            dashboards: req["dashboard_version"] == 1,
            plugins: cfg!(feature = "plugins") && req["plugin_version"] == 1,
            clears: req["clear_version"] == 1,
        }
    }

    pub fn pending(&self, db: &Connection, after: i64) -> Result<Value> {
        // Filter before LIMIT: even a full page of unsupported plugins must
        // not block a normal split, tab, or dashboard.
        let mut pending = agents::rows(
            db,
            "SELECT seq,data FROM placements WHERE seq>? AND (? OR json_type(data,'$.plugin') IS NULL)
             AND (? OR json_type(data,'$.mobile_tab.clear') IS NULL OR json_array_length(data,'$.agents')>0)
             ORDER BY seq LIMIT 64",
            (after, self.plugins, self.clears),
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
            // Legacy acknowledgements are cumulative. If one crosses a skipped
            // open, move all pending plugins past the saved cursor atomically,
            // keeping their order even across interleaved tabs or page breaks.
            let last: Option<i64> = tx
                .query_row(
                    "SELECT max(seq) FROM placements WHERE json_type(data,'$.plugin')='text'
                 HAVING min(seq)<=?",
                    [seq],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(last) = last {
                tx.execute(
                    "INSERT INTO placements(data) SELECT data FROM placements
                    WHERE json_type(data,'$.plugin')='text' ORDER BY seq",
                    [],
                )?;
                tx.execute(
                    "DELETE FROM placements WHERE seq<=? AND json_type(data,'$.plugin')='text'",
                    [last],
                )?;
            }
        }
        tx.execute("DELETE FROM placements WHERE seq<=?", [seq])?;
        Ok(())
    }
}
