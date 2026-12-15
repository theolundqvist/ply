use crate::Result;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    env, fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink},
    path::{Path, PathBuf},
};

type Stamp = (u64, i64, i64);
fn stamp(m: &fs::Metadata) -> Stamp {
    (m.ino(), m.ctime(), m.ctime_nsec())
}

#[derive(PartialEq)]
pub(super) struct Source {
    pub path: PathBuf,
    script: Stamp,
    registry: Option<Stamp>,
    configs: Vec<(&'static str, PathBuf, Stamp)>,
}

impl Source {
    pub fn current() -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").ok_or("HOME missing")?);
        let xdg = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        let path = env::var_os("PLYWAKE_MCP_HUB")
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg.join("omp/agent/mcp-hub/hub.ts"));
        let script = fs::metadata(&path).map_err(|e| {
            format!(
                "MCP hub {}: {e}; set PLYWAKE_MCP_HUB to the installed hub executable",
                path.display()
            )
        })?;
        let registry = match fs::metadata(path.with_file_name("servers.json")) {
            Ok(m) => Some(stamp(&m)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let mut source = Self {
            path,
            script: stamp(&script),
            registry,
            configs: Vec::new(),
        };
        if source.external() {
            return Ok(source);
        }
        for (name, root, file) in [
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

    pub fn external(&self) -> bool {
        self.registry.is_none() && env::var_os("PLYWAKE_MCP_HUB").is_some()
    }

    fn catalog(&self) -> Result<Catalog> {
        let mut catalog = Catalog::default();
        if self.registry.is_some() {
            let bytes = fs::read(self.path.with_file_name("servers.json"))?;
            catalog.servers =
                serde_json::from_slice(&bytes).map_err(|_| "Invalid OMP MCP registry")?;
            for name in catalog.servers.keys() {
                catalog.sources.insert(name.clone(), "OMP".into());
            }
        }
        for (source, path, _) in &self.configs {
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

    pub fn services(&self) -> Result<Value> {
        Ok(self
            .catalog()?
            .sources
            .into_iter()
            .map(|(name, source)| json!({"name":name, "source":source}))
            .collect())
    }

    pub fn overlay(&self) -> Result<Option<Overlay>> {
        if self.configs.is_empty() {
            return Ok(None);
        }
        let catalog = self.catalog()?;
        if !catalog.changed {
            return Ok(None);
        }
        Overlay::new(&self.path, &catalog.servers).map(Some)
    }
}

#[derive(Default)]
struct Catalog {
    servers: Map<String, Value>,
    sources: BTreeMap<String, String>,
    changed: bool,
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
            if !self.servers.contains_key(&key) {
                self.sources.insert(key.clone(), source.into());
                self.servers.insert(key, server);
                self.changed = true;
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
    if command.is_empty()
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

// The installed gateway resolves servers.json relative to its entrypoint.
// Give each generation a private snapshot only until it has initialized.
pub(super) struct Overlay {
    pub path: PathBuf,
    registry: fs::File,
}

impl Overlay {
    fn new(script: &Path, servers: &Map<String, Value>) -> Result<Self> {
        let dir = crate::home().join(format!("mcp-{}", crate::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let target = dir.join("servers.json");
        let registry = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&target)?;
        let mut overlay = Self {
            path: dir.join(script.file_name().unwrap()),
            registry,
        };
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            fs::remove_file(&target)?;
            let fd = overlay.registry.as_raw_fd();
            symlink(format!("/proc/{}/fd/{fd}", std::process::id()), &target)?;
        }
        serde_json::to_writer(&mut overlay.registry, servers)?;
        fs::copy(script, &overlay.path)?;
        for name in ["node_modules", "oauth.ts", "package.json"] {
            symlink(script.with_file_name(name), dir.join(name))?;
        }
        Ok(overlay)
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.path.parent().unwrap());
    }
}
