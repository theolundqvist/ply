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

pub fn services(args: &[String]) -> Result<Value> {
    // Keep discovery separate from CLI argument parsing: a name is never a flag
    // and a request with a tool always asks for its schema.
    let params = match args {
        [] => {
            let source = registry::Source::current()?;
            if !source.external() {
                return source.services();
            }
            json!({})
        }
        [service] if !service.is_empty() => json!({"service":service}),
        [service, tool] if !service.is_empty() && !tool.is_empty() => {
            json!({"service":service, "tool":tool, "op":"schema"})
        }
        _ => return Err("Invalid MCP discovery path".into()),
    };
    let hub = stdio::shared()?;
    let result = unpack(hub.receive(hub.call(params)?)?)?;
    let text = result.as_str().ok_or("Expected MCP discovery text")?;
    match args {
        [] => Ok(rows(&result)?
            .map(|name| json!({"name":name,"source":"OMP"}))
            .collect()),
        [_] => {
            let mut tools = Vec::new();
            for row in rows(&result)? {
                let (name, summary) = row.split_once(" — ").ok_or("Invalid MCP tool summary")?;
                tools.push(json!({"name":name,"summary":summary}));
            }
            if tools.is_empty()
                && !text
                    .lines()
                    .next()
                    .is_some_and(|s| s.ends_with(" — 0 tools"))
            {
                return Err("Invalid MCP tool catalog".into());
            }
            Ok(Value::Array(tools))
        }
        _ => describe(text),
    }
}

fn describe(text: &str) -> Result<Value> {
    // Descriptions can contain their own headings and fenced examples.
    let (about, block) = text
        .rsplit_once("\n## Arguments\n```json\n")
        .ok_or("Missing MCP arguments")?;
    let (_, description) = about.split_once('\n').ok_or("Missing MCP tool heading")?;
    let (schema, _) = block.split_once("\n```").ok_or("Incomplete MCP schema")?;
    let schema: Value = serde_json::from_str(schema)?;
    let schema = schema.as_object().ok_or("Expected an MCP input object")?;
    let required = schema.get("required").and_then(Value::as_array);
    let mut arguments = Vec::new();
    if let Some(properties) = schema.get("properties") {
        for (name, prop) in properties.as_object().ok_or("Invalid MCP arguments")? {
            arguments.push(json!({
                "name":name,
                "description":prop["description"].as_str().unwrap_or_default(),
                "type":argument_type(prop),
                "required":required.is_some_and(|keys| keys.iter().any(|key| key == name)),
            }));
        }
    }
    let mut result = json!({"description":description.trim()});
    result["arguments"] = Value::Array(arguments);
    Ok(result)
}

fn argument_type(schema: &Value) -> String {
    match &schema["type"] {
        Value::String(t) if t == "array" && schema["items"].is_object() => {
            format!("array of {}", argument_type(&schema["items"]))
        }
        Value::String(t) => t.clone(),
        Value::Array(types) => types
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" | "),
        _ => {
            for key in ["anyOf", "oneOf", "allOf"] {
                if let Some(options) = schema[key].as_array() {
                    let sep = if key == "allOf" { " & " } else { " | " };
                    return options
                        .iter()
                        .map(argument_type)
                        .collect::<Vec<_>>()
                        .join(sep);
                }
            }
            if let Some(reference) = schema["$ref"].as_str().and_then(|s| s.strip_prefix("#/")) {
                return reference.rsplit('/').next().unwrap_or(reference).to_owned();
            }
            match &schema["enum"][0] {
                Value::String(_) => "string",
                Value::Number(_) => "number",
                Value::Bool(_) => "boolean",
                _ if schema["properties"].is_object() => "object",
                _ => "any",
            }
            .into()
        }
    }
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
