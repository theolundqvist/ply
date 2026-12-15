mod registry;
mod stdio;

use crate::Result;
use serde_json::{Value, json};
use std::{fmt::Write, io::Read};

const USAGE: &str = "mcp                              list live services
mcp SERVICE                      list tool summaries
mcp SERVICE TOOL --help          show arguments
mcp SERVICE TOOL [JSON|-]        run with an object (or stdin); default {}
mcp search QUERY                 search summaries across all services";

pub fn cli(args: &[String]) -> Result<Value> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(USAGE.into());
    }
    let mut request = json!({"op":"mcp", "args":args});
    let stdin = match args {
        [service, _, input] if service != "search" && service != "--" => input == "-",
        [flag, _, _, input] if flag == "--" => input == "-",
        _ => false,
    };
    if stdin {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        request["args"][args.len() - 1] = Value::String(text);
    }
    crate::rpc(&request)
}

pub fn shutdown() {
    stdio::shutdown();
}

pub fn services() -> Result<Value> {
    let source = registry::Source::current()?;
    if source.external() {
        let hub = stdio::shared()?;
        let catalog = unpack(hub.receive(hub.call(json!({}))?)?)?;
        return Ok(rows(&catalog)?
            .map(|name| json!({"name":name,"source":"OMP"}))
            .collect());
    }
    source.services()
}

pub fn handle(args: &[String]) -> Result<Value> {
    let args = match args {
        [flag] if flag == "--help" || flag == "-h" => return Ok(USAGE.into()),
        [cmd, words @ ..] if cmd == "search" => {
            let query = words.join(" ").to_lowercase();
            if query.trim().is_empty() {
                return Err("usage: mcp search QUERY".into());
            }
            return search(&query);
        }
        [flag, rest @ ..] if flag == "--" => rest,
        _ => args,
    };
    if args.iter().take(2).any(|s| s.is_empty()) {
        return Err(USAGE.into());
    }
    let params = match args {
        [] => json!({}),
        [service] => json!({"service":service}),
        [service, flag] if flag == "--help" => json!({"service":service}),
        [service, tool] => json!({"service":service, "tool":tool}),
        [service, tool, flag] if flag == "--help" => {
            json!({"service":service, "tool":tool, "op":"schema"})
        }
        [service, tool, raw] => {
            let object: Value = serde_json::from_str(raw)
                .map_err(|e| format!("MCP arguments must be a JSON object: {e}"))?;
            if !object.is_object() {
                return Err("MCP arguments must be a JSON object".into());
            }
            let mut params = json!({"service":service, "tool":tool});
            params["args"] = object;
            params
        }
        _ => return Err(USAGE.into()),
    };
    let discover = params.get("tool").is_none() || params.get("op").is_some();
    let hub = stdio::shared()?;
    let mut result = unpack(hub.receive(hub.call(params)?)?)?;
    if discover && let Value::String(text) = &mut result {
        // Replace the gateway's JSON-only footer with the shell invocation.
        if let Some(i) = text.rfind("\nCall mcp with ") {
            text.truncate(i);
        }
        match args {
            [] => text.push_str("\nmcp SERVICE | mcp search QUERY"),
            [service, tool, _] => write!(text, "\nmcp {service} {tool} 'JSON'")?,
            [service, ..] => write!(text, "\nmcp {service} TOOL --help")?,
        }
    }
    Ok(result)
}

// Keep structured and multi-part results intact. Ordinary text should pipe
// directly to shell tools without a second layer of JSON quoting.
fn unpack(mut result: Value) -> Result<Value> {
    let Some(content) = result["content"].as_array() else {
        return Err("Invalid MCP tool result".into());
    };
    if result["isError"] == true {
        let message = content
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        return Err(if message.is_empty() {
            "MCP tool failed".into()
        } else {
            message.into()
        });
    }
    if result.get("structuredContent").is_none()
        && let [part] = content.as_slice()
        && part["type"] == "text"
        && part["text"].is_string()
    {
        return Ok(result["content"][0]["text"].take());
    }
    Ok(result)
}

fn rows(result: &Value) -> Result<impl Iterator<Item = &str>> {
    Ok(result
        .as_str()
        .ok_or("Expected a text catalog from MCP hub")?
        .lines()
        .filter_map(|line| line.strip_prefix("- ")))
}

fn search(query: &str) -> Result<Value> {
    let hub = stdio::shared()?;
    let services = unpack(hub.receive(hub.call(json!({}))?)?)?;
    let mut calls = Vec::new();
    for service in rows(&services)? {
        // Only explicit global search asks all services for summaries. Send
        // first, then collect in catalog order, without a thread per service.
        calls.push((service, hub.call(json!({"service":service}))?));
    }
    let words: Vec<_> = query.split_whitespace().collect();
    let mut hits = String::new();
    let mut errors = String::new();
    for (service, call) in calls {
        let name = service.to_lowercase();
        let remaining: Vec<_> = words
            .iter()
            .copied()
            .filter(|word| !name.contains(*word))
            .collect();
        if remaining.is_empty() {
            writeln!(hits, "{service}")?;
        }
        let list = match hub.receive(call).and_then(unpack) {
            Ok(list) => list,
            Err(e) => {
                writeln!(errors, "{service}: {e}")?;
                continue;
            }
        };
        for tool in rows(&list)? {
            if !remaining.is_empty() {
                let lower = tool.to_lowercase();
                if !remaining.iter().all(|word| lower.contains(*word)) {
                    continue;
                }
            }
            writeln!(hits, "{service} {tool}")?;
        }
    }
    if hits.is_empty() {
        hits.push_str("No matching services or tools.\n");
    }
    if !errors.is_empty() {
        write!(hits, "\nUnavailable catalogs:\n{errors}")?;
    }
    hits.pop();
    Ok(Value::String(hits))
}
