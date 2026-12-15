//! A tab expression is a tree of equal-width columns (`|`) or equal-height rows (`/`).
//! Leaves index the resolved agent list, never the desktop's local pane IDs.
use crate::{Result, Value, json};

pub fn parse(
    input: &str,
    resolve: impl Fn(&str) -> Result<String>,
) -> Result<(Vec<String>, Value)> {
    let mut ids = Vec::new();
    let mut rest = input;
    let tree = group(&mut rest, 0, &mut |name| {
        let id = resolve(name)?;
        if ids.contains(&id) {
            return Err(format!("agent appears twice: {name}").into());
        }
        if ids.len() >= 48 {
            return Err("at most 48 panes per layout".into());
        }
        ids.push(id);
        Ok(json!(ids.len() - 1))
    })?;
    if !rest.is_empty() {
        return Err(format!("unexpected layout text: {rest}").into());
    }
    Ok((ids, tree))
}

fn group(
    rest: &mut &str,
    depth: usize,
    leaf: &mut impl FnMut(&str) -> Result<Value>,
) -> Result<Value> {
    if depth > 16 {
        return Err("layout nested too deeply".into());
    }
    let mut axis = None;
    let mut parts = Vec::new();
    loop {
        *rest = rest.trim_start();
        let part = if let Some(inner) = rest.strip_prefix('(') {
            *rest = inner;
            let part = group(rest, depth + 1, leaf)?;
            *rest = rest.strip_prefix(')').ok_or("missing ')' in layout")?;
            part
        } else {
            let end = rest
                .find(|c: char| c.is_whitespace() || "()/|".contains(c))
                .unwrap_or(rest.len());
            if end == 0 {
                return Err("expected an agent ID or '(' in layout".into());
            }
            let (id, tail) = rest.split_at(end);
            *rest = tail;
            leaf(id)?
        };
        parts.push(part);
        *rest = rest.trim_start();
        let Some(op @ ('|' | '/')) = rest.chars().next() else {
            break;
        };
        if axis.replace(op).is_some_and(|prev| prev != op) {
            return Err("group mixed splits with parentheses, e.g. 'A | (B / C)'".into());
        }
        *rest = &rest[1..];
    }
    Ok(match axis {
        None => parts.pop().unwrap(),
        Some(_) => json!({"horizontal":axis == Some('|'),"parts":parts}),
    })
}
