mod http;
mod oauth;
mod registry;
mod stdio;

use crate::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt::Write,
    io::Read,
    sync::{Arc, Mutex},
    time::Duration,
};

static HUB: Mutex<Option<Arc<Hub>>> = Mutex::new(None);

struct Hub {
    source: registry::Source,
    servers: BTreeMap<String, Service>,
    defaults: BTreeSet<String>,
}

struct Service {
    origin: String,
    config: Value,
    legacy: bool,
    client: Mutex<Option<Arc<Client>>>,
}

enum Client {
    Stdio(stdio::Client),
    Http(Box<http::Client>),
}

fn timeout() -> Duration {
    Duration::from_millis(
        std::env::var("MCP_HUB_CALL_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|n| *n > 0)
            .unwrap_or(60_000),
    )
}

fn expand(value: &str) -> Result<String> {
    let mut rest = value;
    let mut out = String::new();
    while let Some((before, tail)) = rest.split_once("${env:") {
        let (key, after) = tail
            .split_once('}')
            .ok_or("Malformed MCP environment reference")?;
        if key.is_empty() || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err("Invalid MCP environment name".into());
        }
        out.push_str(before);
        let value = std::env::var(key)
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let dir = std::env::var_os("CREDENTIALS_DIRECTORY")?;
                std::fs::read_to_string(std::path::PathBuf::from(dir).join(format!("mcp-{key}")))
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| format!("Missing MCP environment variable {key}"))?;
        out.push_str(&value);
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

fn initialize() -> Value {
    json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"ply","version":env!("CARGO_PKG_VERSION")}})
}

fn protocol(info: &Value) -> Result<&str> {
    if !info["capabilities"]["tools"].is_object() {
        return Err("MCP server does not advertise tools".into());
    }
    match info["protocolVersion"].as_str() {
        Some(version @ ("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05")) => Ok(version),
        _ => Err("Unsupported MCP protocol version".into()),
    }
}

fn result(mut reply: Value) -> Result<Value> {
    if let Some(error) = reply.get("error") {
        return Err(error["message"]
            .as_str()
            .unwrap_or("MCP request failed")
            .to_owned()
            .into());
    }
    reply
        .get_mut("result")
        .map(Value::take)
        .ok_or_else(|| "Missing MCP result".into())
}

fn shared() -> Result<Arc<Hub>> {
    let source = registry::Source::current()?;
    let mut slot = HUB.lock().unwrap();
    if let Some(hub) = &*slot
        && source == hub.source
    {
        return Ok(hub.clone());
    }
    let mut catalog = source.catalog()?;
    let servers = catalog
        .sources
        .into_iter()
        .map(|(name, origin)| {
            let config = catalog.servers.remove(&name).unwrap();
            let legacy = catalog.legacy.contains(&name);
            (
                name,
                Service {
                    origin,
                    config,
                    legacy,
                    client: Mutex::new(None),
                },
            )
        })
        .collect();
    let hub = Arc::new(Hub {
        source,
        servers,
        defaults: catalog.defaults.into_values().collect(),
    });
    let previous = slot.replace(hub.clone());
    drop(slot);
    drop(previous);
    Ok(hub)
}

impl Hub {
    fn client(&self, name: &str) -> Result<Arc<Client>> {
        let server = self
            .servers
            .get(name)
            .ok_or_else(|| format!("Unknown MCP service {name}. Run ply mcp list."))?;
        let mut slot = server.client.lock().unwrap();
        if let Some(client) = &*slot
            && !matches!(&**client,Client::Stdio(c) if c.closed())
        {
            return Ok(client.clone());
        }
        let client = Arc::new(if server.config["url"].is_string() {
            Client::Http(Box::new(http::Client::new(
                name,
                &server.config,
                server.legacy,
            )?))
        } else {
            Client::Stdio(stdio::Client::start(&server.config)?)
        });
        *slot = Some(client.clone());
        Ok(client)
    }

    fn tools(&self, name: &str) -> Result<Vec<Value>> {
        let client = self.client(name)?;
        let mut params = json!({});
        let mut cursors = HashSet::new();
        let mut tools = Vec::new();
        loop {
            let mut page = client.request("tools/list", params)?;
            let batch = page["tools"].as_array_mut().ok_or("Missing MCP tools")?;
            if !batch.iter().all(|t| t["name"].is_string()) {
                return Err("Missing MCP tool name".into());
            }
            tools.append(batch);
            let Some(cursor) = page["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                return Ok(tools);
            };
            if !cursors.insert(cursor.to_owned()) {
                return Err("Repeated MCP tool cursor".into());
            }
            params = json!({"cursor":cursor});
        }
    }

    fn tool(&self, service: &str, name: &str) -> Result<Value> {
        self.tools(service)?
            .into_iter()
            .find(|t| t["name"] == name)
            .ok_or_else(|| format!("No tool {name} on {service}").into())
    }
}

impl Client {
    fn request(&self, method: &str, params: Value) -> Result<Value> {
        match self {
            Self::Stdio(c) => c.request(method, params),
            Self::Http(c) => c.request(method, params),
        }
    }
}

fn summary(tool: &Value) -> String {
    let first = tool["description"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .trim();
    if let Some((end, _)) = first.char_indices().nth(160) {
        format!("{}…", &first[..end])
    } else {
        first.into()
    }
}

const USAGE: &str =
    "ply mcp list [--all]                list services; --all includes sources and alternates
ply mcp search QUERY                search default services and tool summaries
ply mcp tools SERVICE               list tool summaries
ply mcp describe SERVICE TOOL       show arguments
ply mcp call SERVICE TOOL [JSON|-]  run with a JSON object or - for stdin; default {}";

pub fn cli(mut args: Vec<String>, run: impl FnOnce(&[String]) -> Result<Value>) -> Result<Value> {
    let Some((verb, rest)) = args.split_first() else {
        return Ok(USAGE.into());
    };
    match (verb.as_str(), rest) {
        ("help" | "--help" | "-h", []) => return Ok(USAGE.into()),
        (_, _) if rest.iter().any(|s| matches!(s.as_str(), "--help" | "-h")) => {
            return Ok(USAGE.into());
        }
        ("list", []) => return run(&[]),
        ("list", [flag]) if flag == "--all" => return run(rest),
        ("search", [_, ..]) if rest.iter().any(|s| !s.trim().is_empty()) => return run(&args),
        (_, _) if rest.iter().take(2).any(|s| s.trim().is_empty()) => return Err(USAGE.into()),
        ("tools", [_]) | ("call", [_, _]) => (),
        ("describe", [_, _]) => args.push("--help".into()),
        ("call", [_, _, input]) => {
            if input == "-" {
                args[3].clear();
                std::io::stdin().read_to_string(&mut args[3])?;
            }
        }
        _ => return Err(USAGE.into()),
    }
    // Escape the service name on the positional wire, even if it is literally "search".
    args[0] = "--".into();
    run(&args)
}

pub fn shutdown() {
    let hub = HUB.lock().unwrap().take();
    drop(hub);
}

pub fn services(args: &[String]) -> Result<Value> {
    let hub = shared()?;
    match args {
        [] => Ok(hub
            .defaults
            .iter()
            .map(|name| json!({"name":name,"source":hub.servers[name].origin}))
            .collect()),
        [name] => Ok(hub
            .tools(name)?
            .iter()
            .map(|t| json!({"name":t["name"],"summary":summary(t)}))
            .collect()),
        [name, tool] => describe(&hub.tool(name, tool)?),
        _ => Err("Invalid MCP discovery path".into()),
    }
}

fn describe(tool: &Value) -> Result<Value> {
    let description = tool["description"].as_str().unwrap_or_default();
    let schema = tool["inputSchema"]
        .as_object()
        .ok_or("Expected an MCP input object")?;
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
        [flag] if flag == "--all" => {
            let hub = shared()?;
            let mut out = String::from("# All MCP connections\n");
            for (name, server) in &hub.servers {
                let kind = if hub.defaults.contains(name) {
                    "default"
                } else {
                    "alternate"
                };
                write!(out, "\n- {name} — {} ({kind})", server.origin)?;
            }
            out.push_str("\n\nply mcp tools SERVICE");
            return Ok(out.into());
        }
        [cmd, words @ ..] if cmd == "search" => {
            let query = words.join(" ").to_lowercase();
            if query.trim().is_empty() {
                return Err("usage: ply mcp search QUERY".into());
            }
            return search(&query);
        }
        [flag, rest @ ..] if flag == "--" => rest,
        _ => args,
    };
    if args.iter().take(2).any(|s| s.is_empty()) {
        return Err(USAGE.into());
    }
    let hub = shared()?;
    match args {
        [] => {
            let mut out = String::from("# Local MCP services\n");
            for name in &hub.defaults {
                write!(out, "\n- {name}")?;
            }
            out.push_str("\n\nply mcp tools SERVICE | ply mcp search QUERY");
            if hub.defaults.len() < hub.servers.len() {
                out.push_str(" | ply mcp list --all for alternate connections");
            }
            Ok(out.into())
        }
        [service] | [service, _] if args.len() == 1 || args[1] == "--help" => {
            let tools = hub.tools(service)?;
            let mut out = format!("# {service} — {} tools\n", tools.len());
            for t in tools {
                write!(out, "\n- {} — {}", t["name"].as_str().unwrap(), summary(&t))?;
            }
            write!(out, "\n\nply mcp describe {service} TOOL")?;
            Ok(out.into())
        }
        [service, name, flag] if flag == "--help" => {
            let tool = hub.tool(service, name)?;
            let about = tool["description"].as_str().unwrap_or_default();
            let schema = serde_json::to_string_pretty(&tool["inputSchema"])?;
            Ok(format!("# {service}/{name}\n\n{about}\n\n## Arguments\n```json\n{schema}\n```\nply mcp call {service} {name} 'JSON'").into())
        }
        [service, name] | [service, name, _] => {
            let object: Value = serde_json::from_str(args.get(2).map_or("{}", String::as_str))
                .map_err(|e| format!("MCP arguments must be a JSON object: {e}"))?;
            if !object.is_object() {
                return Err("MCP arguments must be a JSON object".into());
            }
            let mut params = json!({"name":name});
            params["arguments"] = object;
            unpack(hub.client(service)?.request("tools/call", params)?)
        }
        _ => Err(USAGE.into()),
    }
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

pub fn adapter(mut input: Value) -> Result<Value> {
    let service = input["service"].as_str().unwrap_or_default();
    let tool = input["tool"].as_str().unwrap_or_default();
    let mut args = vec!["--".to_owned()];
    if !service.is_empty() {
        args.push(service.to_owned());
    }
    if !tool.is_empty() {
        if service.is_empty() {
            return Err("Specify a service".into());
        }
        if input["op"] != "schema" {
            let client = shared()?.client(service)?;
            let mut params = json!({"name":tool});
            params["arguments"] = match input["args"].take() {
                Value::Null => json!({}),
                obj @ Value::Object(_) => obj,
                _ => return Err("Expected an object for MCP arguments".into()),
            };
            return client.request("tools/call", params);
        }
        args.push(tool.to_owned());
        args.push("--help".to_owned());
    }
    let text = handle(&args)?;
    Ok(json!({"content":[{"type":"text","text":text}]}))
}

fn search(query: &str) -> Result<Value> {
    let hub = shared()?;
    let names: Vec<_> = hub.defaults.iter().collect();
    let words: Vec<_> = query.split_whitespace().collect();
    let mut hits = String::new();
    let mut errors = String::new();
    for batch in names.chunks(4) {
        let catalogs = std::thread::scope(|scope| {
            let calls: Vec<_> = batch
                .iter()
                .map(|name| scope.spawn(|| hub.tools(name)))
                .collect();
            calls
                .into_iter()
                .map(|c| c.join().unwrap())
                .collect::<Vec<_>>()
        });
        for (service, call) in batch.iter().zip(catalogs) {
            let name = service.to_lowercase();
            let remaining: Vec<_> = words
                .iter()
                .copied()
                .filter(|word| !name.contains(*word))
                .collect();
            if remaining.is_empty() {
                writeln!(hits, "ply mcp tools {service}")?;
            }
            let list = match call {
                Ok(list) => list,
                Err(e) => {
                    writeln!(errors, "{service}: {e}")?;
                    continue;
                }
            };
            for t in list {
                let tool = format!("{} — {}", t["name"].as_str().unwrap(), summary(&t));
                if !remaining.is_empty() {
                    let lower = tool.to_lowercase();
                    if !remaining.iter().all(|word| lower.contains(*word)) {
                        continue;
                    }
                }
                writeln!(hits, "ply mcp describe {service} {tool}")?;
            }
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
