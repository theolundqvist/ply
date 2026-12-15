use crate::{Connection, Result, Value, agents, commands, json};
use std::path::Path;

pub const HELP: &str =
    "Manage shortcuts on the connected desktop (plywake project or agent project):
  plywake project list
  plywake project create DIR [NAME]    Save a shortcut without switching tabs
  plywake project rename PROJECT NAME
  plywake project icon PROJECT SYMBOL  Use '' to restore the initial
  plywake project forget PROJECT       Keep files and sessions
  plywake project current [--agent ID]
  plywake project select PROJECT [--agent ID]
  plywake project clear [--agent ID]   Keep the tab directory
PROJECT is an absolute host path or unique name. Tab commands default to the caller's tab
or the focused tab outside an agent. Existing agents keep their working directories.";

pub fn run(db: &Connection, q: &Value, raw: &[String]) -> Result<Value> {
    let args = agents::Args::parse(raw)?;
    let action = args.words.first().map(String::as_str).unwrap_or("list");
    let tab = matches!(action, "current" | "select" | "clear");
    if args.flags.keys().any(|key| !tab || key != "agent") {
        return Err(HELP.into());
    }
    let target = if tab {
        args.get("agent")
            .or(q["caller"].as_str())
            .map(|id| agents::resolve(db, id))
            .transpose()?
    } else {
        None
    };
    let mut request = json!({"project":action,"target":target});
    let words = args.words.get(1..).unwrap_or_default();
    match (action, words) {
        ("list" | "current" | "clear", []) => (),
        ("create", [dir] | [dir, _]) if !dir.trim().is_empty() => {
            let path = Path::new(q["cwd"].as_str().unwrap_or("")).join(dir);
            let path: std::path::PathBuf = path.components().collect();
            if !path.is_absolute() {
                return Err("expected absolute host path".into());
            }
            request["path"] = json!(path);
            request["name"] = json!(
                words
                    .get(1)
                    .map(String::as_str)
                    .or_else(|| path.file_name()?.to_str())
                    .unwrap_or("/")
            );
        }
        ("select" | "forget", [key]) => request["key"] = json!(key),
        ("rename" | "icon", [key, value]) => {
            request["key"] = json!(key);
            request[if action == "rename" { "name" } else { "icon" }] = json!(value.trim());
        }
        _ => return Err(HELP.into()),
    }
    if request["name"]
        .as_str()
        .is_some_and(|s| s.trim().is_empty())
    {
        return Err("expected a project name".into());
    }
    let mut reply = commands::dispatch(request)?;
    Ok(reply
        .get_mut("result")
        .ok_or("update the desktop to manage projects")?
        .take())
}
