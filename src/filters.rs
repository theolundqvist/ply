use crate::{Result, Value, commands, json};
include!("../shared/filters.rs");

pub const HELP: &str = "Tab filters on the connected desktop:
  ply ui filter list
  ply ui filter save NAME QUERY    Create or replace a named query
  ply ui filter rename NAME NEW_NAME
  ply ui filter delete NAME
  ply ui filter use NAME
  ply ui filter apply QUERY
  ply ui filter clear
Example: ply ui filter save 'needs me' '(status:waiting_user status:errored) AND -project:games'
Fields: name:, cwd:, project:, status:waiting_user|errored|working|unread|waiting_other|idle.
Adjacent terms mean OR. Use AND, parentheses, - to exclude, and double quotes for spaces.";

pub fn run(args: &[String]) -> Result<Value> {
    let action = parse_action(args).ok_or(HELP)?;
    let mut reply = commands::dispatch(json!({"filter": action}))?;
    Ok(reply
        .get_mut("result")
        .ok_or("update the desktop to manage filters")?
        .take())
}

fn parse_action(args: &[String]) -> Option<FilterAction> {
    use FilterAction::*;
    Some(
        match args.split_first().map(|(op, rest)| (op.as_str(), rest)) {
            None | Some(("list", [])) => List,
            Some(("save", [name, query @ ..])) if !query.is_empty() => {
                Save(name.clone(), query.join(" "))
            }
            Some(("rename", [name, new])) => Rename(name.clone(), new.clone()),
            Some(("delete", [name])) => Delete(name.clone()),
            Some(("use", [name])) => Use(name.clone()),
            Some(("apply", query)) if !query.is_empty() => Apply(query.join(" ")),
            Some(("clear", [])) => Clear,
            _ => return None,
        },
    )
}
