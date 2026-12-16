use crate::Result;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, env, fs, os::unix::fs::MetadataExt, path::PathBuf};

type Stamp = (u64, i64, i64);
fn stamp(m: &fs::Metadata) -> Stamp {
    (m.ino(), m.ctime(), m.ctime_nsec())
}

#[derive(PartialEq)]
pub(super) struct Source {
    configs: Vec<(&'static str, PathBuf, Stamp)>,
}

impl Source {
    pub fn current() -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").ok_or("HOME missing")?);
        let xdg = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        let mut source = Self {
            configs: Vec::new(),
        };
        for (name, root, file) in [
            ("Ply", &xdg, "ply/servers.json"),
            ("Ply", &xdg, "ply/mcp.json"),
            ("OMP", &xdg, "omp/agent/mcp.json"),
            ("OMP", &home, ".omp/agent/mcp.json"),
            ("Pi", &home, ".pi/agent/mcp.json"),
            ("Codex", &home, ".codex/config.toml"),
            ("Codex", &xdg, "codex/config.toml"),
            ("Claude Code", &home, ".claude.json"),
            ("Claude Desktop", &xdg, "Claude/claude_desktop_config.json"),
            (
                "Antigravity",
                &home,
                ".gemini/antigravity-cli/mcp_config.json",
            ),
            (
                "Antigravity",
                &home,
                ".gemini/antigravity-cli/settings.json",
            ),
            ("Antigravity", &home, ".gemini/antigravity/mcp_config.json"),
            ("Gemini CLI", &home, ".gemini/settings.json"),
            ("Cursor", &home, ".cursor/mcp.json"),
            ("Windsurf", &home, ".codeium/windsurf/mcp_config.json"),
            ("OpenCode", &xdg, "opencode/opencode.json"),
            ("OpenCode", &xdg, "opencode/opencode.jsonc"),
            ("VS Code", &xdg, "Code/User/mcp.json"),
            ("VS Code Insiders", &xdg, "Code - Insiders/User/mcp.json"),
            ("Copilot", &home, ".copilot/mcp-config.json"),
            ("Zed", &xdg, "zed/settings.json"),
            ("Amp", &xdg, "amp/settings.json"),
            ("Kiro", &home, ".kiro/settings/mcp.json"),
            ("Qwen Code", &home, ".qwen/settings.json"),
            ("Droid", &home, ".factory/mcp.json"),
        ] {
            let path = root.join(file);
            let Ok(m) = fs::symlink_metadata(&path) else {
                continue;
            };
            if m.is_file()
                && m.uid() == unsafe { libc::geteuid() }
                && m.mode() & 0o022 == 0
                && path.canonicalize().is_ok_and(|p| p == path)
            {
                source.configs.push((name, path, stamp(&m)));
            }
        }
        Ok(source)
    }

    pub fn catalog(&self) -> Result<Catalog> {
        let mut catalog = Catalog::default();
        for (source, path, _) in &self.configs {
            if path.ends_with("ply/servers.json") {
                let servers: Value = serde_json::from_slice(&fs::read(path)?)
                    .map_err(|_| "Invalid Ply MCP registry")?;
                catalog.add(source, &json!({"mcpServers": servers}), "mcpServers", false);
                catalog.legacy.extend(catalog.servers.keys().cloned());
                continue;
            }
            let Ok(text) = fs::read_to_string(path) else {
                continue;
            };
            let config: Option<Value> = if path.extension().is_some_and(|s| s == "toml") {
                toml::from_str(&text).ok()
            } else {
                jsonc_parser::parse_to_serde_value(&text, &Default::default()).ok()
            };
            let Some(config) = config else { continue };
            let field = match *source {
                "Codex" => "mcp_servers",
                "VS Code" | "VS Code Insiders" => "servers",
                "OpenCode" => "mcp",
                "Zed" => "context_servers",
                "Amp" => "amp.mcpServers",
                _ => "mcpServers",
            };
            catalog.add(source, &config, field, false);
            // Claude records user-added local endpoints here. Never read a project
            // path or run a command from a project-scoped registration.
            if *source == "Claude Code"
                && let Some(projects) = config["projects"].as_object()
            {
                for project in projects
                    .values()
                    .filter(|p| p["hasTrustDialogAccepted"] == true)
                {
                    catalog.add(source, project, "mcpServers", true);
                }
            }
        }
        Ok(catalog)
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    pub servers: Map<String, Value>,
    pub defaults: BTreeMap<String, String>,
    pub sources: BTreeMap<String, String>,
    pub legacy: std::collections::HashSet<String>,
}

impl Catalog {
    fn add(&mut self, source: &str, config: &Value, field: &str, remote_only: bool) {
        let Some(servers) = config[field].as_object() else {
            return;
        };
        let disabled = config["disabledMcpServers"].as_array();
        for (name, entry) in servers {
            if name.is_empty()
                || matches!(name.as_str(), "." | ".." | "__proto__" | "constructor")
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
                || (source == "OMP" && name == "hub")
                || entry["enabled"] == false
                || entry["disabled"] == true
                || disabled.is_some_and(|list| list.iter().any(|v| v == name))
            {
                continue;
            }
            let Some(server) = normalize(entry, remote_only) else {
                continue;
            };
            let mut key = name.clone();
            let mut suffix = 0;
            while let Some(current) = self.servers.get(&key) {
                if current == &server {
                    let labels = self.sources.get_mut(&key).unwrap();
                    if !labels.split(", ").any(|label| label == source) {
                        labels.push_str(", ");
                        labels.push_str(source);
                    }
                    break;
                }
                suffix += 1;
                key = format!("{name}-{suffix}");
            }
            // Group by the declared name, not a suffix: e.g. "db-1" can itself be a server.
            self.defaults
                .entry(name.clone())
                .or_insert_with(|| key.clone());
            if !self.servers.contains_key(&key) {
                self.sources.insert(key.clone(), source.into());
                self.servers.insert(key, server);
            }
        }
    }
}

fn normalize(entry: &Value, remote_only: bool) -> Option<Value> {
    if let Some(url) = ["url", "httpUrl", "serverUrl"]
        .into_iter()
        .find_map(|k| entry[k].as_str())
    {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return None;
        }
        let mut server = json!({"url":url});
        let mut headers = Map::new();
        for key in ["headers", "http_headers"] {
            if let Some(map) = entry[key].as_object() {
                for (key, value) in map {
                    headers.insert(key.clone(), value.as_str()?.into());
                }
            }
        }
        if let Some(map) = entry["env_http_headers"].as_object() {
            for (key, var) in map {
                headers.insert(key.clone(), format!("${{env:{}}}", var.as_str()?).into());
            }
        }
        if let Some(var) = entry["bearer_token_env_var"].as_str() {
            headers.insert(
                "Authorization".into(),
                format!("Bearer ${{env:{var}}}").into(),
            );
        }
        if !headers.is_empty() {
            server["headers"] = headers.into();
        }
        if let Some(port) = entry["oauthCallbackPort"].as_u64() {
            server["oauthCallbackPort"] = port.into();
        }
        return Some(server);
    }
    if remote_only {
        return None;
    }
    let (command, args) = if let Some(words) = entry["command"].as_array() {
        let (command, args) = words.split_first()?;
        (command.as_str()?, args)
    } else {
        let args = match &entry["args"] {
            Value::Null => &[][..],
            Value::Array(args) => args.as_slice(),
            _ => return None,
        };
        (entry["command"].as_str()?, args)
    };
    // Other clients can register Ply itself as their single stdio server.
    if std::path::Path::new(command).ends_with("ply-mcp")
        || command.is_empty()
        || (command.contains('/') && !command.starts_with('/'))
        || !args.iter().all(Value::is_string)
    {
        return None;
    }
    let mut server = json!({"command":command});
    if !args.is_empty() {
        server["args"] = args.into();
    }
    if let Some(vars) = entry["env"]
        .as_object()
        .or_else(|| entry["environment"].as_object())
    {
        if !vars.values().all(Value::is_string) {
            return None;
        }
        server["env"] = vars.clone().into();
    }
    Some(server)
}
