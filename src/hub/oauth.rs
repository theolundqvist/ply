use crate::{Result, id};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use curl::easy::{Easy, List};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use url::{Host, Url, form_urlencoded};

pub(super) struct Auth {
    service: String,
    server: Url,
    port: Option<u16>,
    store: Store,
    pending: Mutex<Option<Pending>>,
}

impl Auth {
    pub(super) fn new(service: &str, url: &str, port: Option<u16>, trusted: bool) -> Result<Self> {
        if matches!(service, "" | "." | "..")
            || !service
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        {
            return Err("Invalid MCP service name".into());
        }
        let mut server = Url::parse(url)?;
        server.set_fragment(None);
        let key = digest(&format!("{service}\0{server}"));
        let root = env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .ok_or("HOME missing")?
            .join("plywake/mcp/auth");
        let path = if trusted {
            root.join(format!("{service}.json"))
        } else {
            root.join(format!("{key}.json"))
        };
        Ok(Self {
            service: service.into(),
            server,
            port: port.filter(|&p| p != 0),
            store: Store { path, key, trusted },
            pending: Mutex::new(None),
        })
    }

    pub(super) fn token(&self) -> Result<Option<String>> {
        if !secure(&self.server) {
            return Ok(None);
        }
        Ok(access(&self.store.load()?["tokens"]).map(str::to_owned))
    }

    pub(super) fn unauthorized(&self, challenge: &str, rejected: Option<&str>) -> Result<String> {
        if !secure(&self.server) {
            return Err("MCP OAuth requires HTTPS or a loopback server".into());
        }
        let mut pending = self.pending.lock().unwrap();
        let mut saved = self.store.load()?;
        if let Some(token) = access(&saved["tokens"]).filter(|t| Some(*t) != rejected) {
            pending.take();
            return Ok(token.into());
        }
        if let Some(signin) = pending.as_ref()
            && !signin.finished()
        {
            return Err(signin.message.clone().into());
        }
        pending.take();
        let provider = Provider::discover(&self.server, challenge)?;
        let mut client = if saved.get("provider").is_some_and(|p| p != &provider.key) {
            Value::Null
        } else {
            saved.get_mut("client").map(Value::take).unwrap_or_default()
        };
        if client["client_id"].is_string()
            && let Some(refresh) = saved["tokens"]["refresh_token"]
                .as_str()
                .filter(|s| !s.is_empty())
        {
            let (status, mut tokens) = provider.exchange(
                &client,
                &[("grant_type", "refresh_token"), ("refresh_token", refresh)],
                None,
            )?;
            // Another hub can rotate the shared token pair while discovery or refresh is in flight.
            if let Some(token) = self.token()?.filter(|t| Some(t.as_str()) != rejected) {
                return Ok(token);
            }
            if (200..300).contains(&status) {
                let token = access(&tokens)
                    .ok_or("OAuth refresh returned no valid bearer token")?
                    .to_owned();
                if !tokens["refresh_token"].is_string() {
                    tokens["refresh_token"] = refresh.into();
                }
                self.store.save(&provider, client, tokens)?;
                return Ok(token);
            }
            match tokens["error"].as_str() {
                Some("invalid_client" | "unauthorized_client") => client = Value::Null,
                Some("invalid_grant" | "invalid_token") => {}
                _ => {
                    return Err(format!(
                        "OAuth refresh failed (HTTP {status}); check the service and try again"
                    )
                    .into());
                }
            }
        }
        let signin = Pending::start(self, provider, client)?;
        let message = signin.message.clone();
        *pending = Some(signin);
        Err(message.into())
    }
}

fn digest(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

fn access(tokens: &Value) -> Option<&str> {
    if tokens["token_type"]
        .as_str()
        .is_some_and(|v| !v.eq_ignore_ascii_case("bearer"))
        || tokens["expires_in"] == 0
    {
        return None;
    }
    tokens["access_token"]
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()))
}

#[derive(Clone)]
struct Store {
    path: PathBuf,
    key: String,
    trusted: bool,
}

impl Store {
    fn load(&self) -> Result<Value> {
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Value::Null),
            Err(e) => return Err(e.into()),
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err("Unsafe MCP OAuth state file ownership or permissions".into());
        }
        let mut bytes = Vec::new();
        file.take(1024 * 1024).read_to_end(&mut bytes)?;
        let mut saved: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid MCP OAuth state")?;
        if saved["endpoint"] != self.key && !(self.trusted && saved.get("endpoint").is_none()) {
            return Ok(Value::Null);
        }
        if let Some(seconds) = saved["tokens"]["expires_in"].as_u64()
            && meta
                .modified()?
                .elapsed()
                .is_ok_and(|age| age.as_secs() >= seconds)
        {
            saved["tokens"]["access_token"] = Value::Null;
        }
        Ok(saved)
    }

    fn save(&self, provider: &Provider, client: Value, tokens: Value) -> Result<()> {
        let dir = self.path.parent().unwrap();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let mut saved = json!({"endpoint":self.key, "provider":provider.key});
        saved["client"] = client;
        saved["tokens"] = tokens;
        let temp = dir.join(id());
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)?;
        let result = file
            .write_all(&serde_json::to_vec(&saved)?)
            .and_then(|_| fs::rename(&temp, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        Ok(result?)
    }
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

fn secure(url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https" || (url.scheme() == "http" && loopback(url)))
}

fn endpoint(server: &Url, raw: &str) -> Result<Url> {
    let url = Url::parse(raw)?;
    if !secure(&url) || (!loopback(server) && loopback(&url)) {
        return Err("Unsafe OAuth endpoint in server metadata".into());
    }
    Ok(url)
}

fn request(
    url: &Url,
    mut headers: List,
    body: Option<&[u8]>,
    stop: Option<&AtomicBool>,
) -> Result<(u32, Value)> {
    let mut http = Easy::new();
    http.url(url.as_str())?;
    http.connect_timeout(Duration::from_secs(5))?;
    http.timeout(Duration::from_secs(15))?;
    http.progress(stop.is_some())?;
    if loopback(url) {
        http.proxy("")?;
    }
    if let Some(body) = body {
        http.post_fields_copy(body)?;
    } else {
        headers.append("MCP-Protocol-Version: 2025-11-25")?;
    }
    headers.append("Accept: application/json")?;
    http.http_headers(headers)?;
    let mut bytes = Vec::new();
    {
        let mut tx = http.transfer();
        if let Some(stop) = stop {
            tx.progress_function(|_, _, _, _| !stop.load(Ordering::Relaxed))?;
        }
        tx.write_function(|chunk| {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Ok(0);
            }
            bytes.extend_from_slice(chunk);
            Ok(chunk.len())
        })?;
        tx.perform()
            .map_err(|e| format!("MCP OAuth request failed (curl error {})", e.code()))?;
    }
    let status = http.response_code()?;
    let value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) if !(200..300).contains(&status) => Value::Null,
        Err(_) => return Err("Invalid OAuth JSON response".into()),
    };
    Ok((status, value))
}

fn metadata(url: &Url) -> Result<Option<Value>> {
    match request(url, List::new(), None, None)? {
        (200..=299, v) if v.is_object() => Ok(Some(v)),
        (400..=499, _) => Ok(None),
        (status, _) => Err(format!("OAuth discovery failed (HTTP {status})").into()),
    }
}

fn parameter(mut params: &str, key: &str) -> Option<String> {
    while let Some((name, value)) = params.split_once('=') {
        let value = value.trim_start();
        let (field, rest) = if let Some(quoted) = value.strip_prefix('"') {
            quoted.split_once('"')?
        } else {
            value.split_once(',').unwrap_or((value, ""))
        };
        if name.trim().eq_ignore_ascii_case(key) && !field.is_empty() {
            return Some(field.trim().into());
        }
        params = rest.trim_start().trim_start_matches(',');
    }
    None
}

fn includes(list: &Value, value: &str) -> bool {
    list.as_array()
        .is_some_and(|a| a.iter().any(|v| v == value))
}

struct Provider {
    issuer: Url,
    token: Url,
    key: String,
    metadata: Value,
    resource: Option<Url>,
    scope: String,
}

impl Provider {
    fn discover(server: &Url, challenge: &str) -> Result<Self> {
        let mut challenge = challenge.trim().splitn(2, char::is_whitespace);
        let scheme = challenge.next().unwrap_or_default();
        if !scheme.is_empty() && !scheme.eq_ignore_ascii_case("bearer") {
            return Err("MCP server requires a configured Authorization header".into());
        }
        let params = challenge.next().unwrap_or_default();
        let protected = if let Some(raw) = parameter(params, "resource_metadata") {
            Some(metadata(&endpoint(server, &raw)?)?.ok_or("OAuth resource metadata not found")?)
        } else {
            let path = server.path().trim_end_matches('/');
            let mut url = server.join(&format!("/.well-known/oauth-protected-resource{path}"))?;
            url.set_query(server.query());
            match metadata(&url)? {
                None if !path.is_empty() => {
                    metadata(&server.join("/.well-known/oauth-protected-resource")?)?
                }
                other => other,
            }
        };
        let mut issuer = server.join("/")?;
        let mut resource = None;
        let mut scope = parameter(params, "scope").unwrap_or_default();
        if let Some(prm) = protected {
            let url = endpoint(
                server,
                prm["resource"]
                    .as_str()
                    .ok_or("Missing OAuth resource identifier")?,
            )?;
            let prefix = url.path().trim_end_matches('/');
            if url.origin() != server.origin()
                || !server
                    .path()
                    .strip_prefix(prefix)
                    .is_some_and(|s| s.is_empty() || s.starts_with('/'))
            {
                return Err("OAuth resource does not match the MCP server".into());
            }
            resource = Some(url);
            if let Some(raw) = prm["authorization_servers"][0].as_str() {
                issuer = endpoint(server, raw)?;
            }
            if scope.is_empty()
                && let Some(scopes) = prm["scopes_supported"].as_array()
            {
                scope = scopes
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
            }
        }
        let path = issuer.path().trim_end_matches('/');
        let mut info = Value::Null;
        for path in [
            format!("/.well-known/oauth-authorization-server{path}"),
            format!("/.well-known/openid-configuration{path}"),
            format!("{path}/.well-known/openid-configuration"),
        ]
        .iter()
        .take(if path.is_empty() { 2 } else { 3 })
        {
            let mut url = issuer.clone();
            url.set_path(path);
            url.set_query(None);
            if let Some(value) = metadata(&url)? {
                info = value;
                break;
            }
        }
        if let Some(raw) = info["issuer"].as_str()
            && Url::parse(raw)? != issuer
        {
            return Err("OAuth issuer does not match authorization server metadata".into());
        }
        let token = match info["token_endpoint"].as_str() {
            Some(raw) => endpoint(&issuer, raw)?,
            None => issuer.join("/token")?,
        };
        let key = digest(&format!("{issuer}\0{token}"));
        Ok(Self {
            issuer,
            token,
            key,
            metadata: info,
            resource,
            scope,
        })
    }

    fn register(&self, redirect: &str) -> Result<Value> {
        let url = match self.metadata["registration_endpoint"].as_str() {
            Some(raw) => endpoint(&self.issuer, raw)?,
            None if self.metadata.is_null() => self.issuer.join("/register")?,
            None => return Err("No OAuth client registration endpoint; configure oauthCallbackPort for a manual client".into()),
        };
        let mut registration = json!({
            "client_name":"MCP hub", "redirect_uris":[redirect],
            "grant_types":["authorization_code", "refresh_token"], "response_types":["code"],
            "token_endpoint_auth_method":"none"
        });
        if !self.scope.is_empty() {
            registration["scope"] = self.scope.as_str().into();
        }
        let mut headers = List::new();
        headers.append("Content-Type: application/json")?;
        let (status, mut client) = request(
            &url,
            headers,
            Some(&serde_json::to_vec(&registration)?),
            None,
        )?;
        if !(200..300).contains(&status) || client["client_id"].as_str().is_none_or(str::is_empty) {
            return Err(format!("OAuth registration failed (HTTP {status}); configure oauthCallbackPort for a manual client").into());
        }
        if client.get("redirect_uris").is_none() {
            client["redirect_uris"] = registration["redirect_uris"].take();
        } else if !includes(&client["redirect_uris"], redirect) {
            return Err("OAuth registration returned a different redirect URI".into());
        }
        Ok(client)
    }

    fn exchange(
        &self,
        client: &Value,
        params: &[(&str, &str)],
        stop: Option<&AtomicBool>,
    ) -> Result<(u32, Value)> {
        let mut body = form_urlencoded::Serializer::new(String::new());
        body.extend_pairs(params.iter().copied());
        if let Some(resource) = &self.resource {
            body.append_pair("resource", resource.as_str());
        }
        let mut headers = List::new();
        headers.append("Content-Type: application/x-www-form-urlencoded")?;
        let id = client["client_id"]
            .as_str()
            .ok_or("Missing OAuth client ID")?;
        let secret = client["client_secret"].as_str().filter(|s| !s.is_empty());
        let methods = &self.metadata["token_endpoint_auth_methods_supported"];
        let supported = |method: &str| {
            methods.as_array().is_none_or(Vec::is_empty) || includes(methods, method)
        };
        let method = client["token_endpoint_auth_method"]
            .as_str()
            .filter(|m| supported(m))
            .unwrap_or_else(|| {
                if secret.is_none() {
                    "none"
                } else if supported("client_secret_basic") {
                    "client_secret_basic"
                } else if supported("client_secret_post") {
                    "client_secret_post"
                } else {
                    "none"
                }
            });
        match (method, secret) {
            ("client_secret_basic", Some(secret)) => {
                let credentials = STANDARD.encode(format!("{id}:{secret}"));
                headers.append(&format!("Authorization: Basic {credentials}"))?;
            }
            ("client_secret_post", Some(secret)) => {
                body.append_pair("client_id", id)
                    .append_pair("client_secret", secret);
            }
            ("none", _) => {
                body.append_pair("client_id", id);
            }
            _ => return Err("Unsupported OAuth client authentication method".into()),
        }
        request(&self.token, headers, Some(body.finish().as_bytes()), stop)
    }
}

struct Pending {
    message: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Pending {
    fn finished(&self) -> bool {
        self.worker.as_ref().unwrap().is_finished()
    }

    fn start(auth: &Auth, provider: Provider, mut client: Value) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", auth.port.unwrap_or(0)))
            .map_err(|e| format!("Cannot bind the local OAuth callback: {e}"))?;
        listener.set_nonblocking(true)?;
        let host = format!("localhost:{}", listener.local_addr()?.port());
        let redirect = format!("http://{host}/callback");
        let info = &provider.metadata;
        if (info.get("response_types_supported").is_some()
            && !includes(&info["response_types_supported"], "code"))
            || (info.get("code_challenge_methods_supported").is_some()
                && !includes(&info["code_challenge_methods_supported"], "S256"))
        {
            return Err("OAuth server must support authorization code with S256 PKCE".into());
        }
        let mut authorize = match info["authorization_endpoint"].as_str() {
            Some(raw) => endpoint(&provider.issuer, raw)?,
            None => provider.issuer.join("/authorize")?,
        };
        if authorize.query().is_some() {
            let original = authorize.clone();
            authorize
                .query_pairs_mut()
                .clear()
                .extend_pairs(original.query_pairs().filter(|(name, _)| {
                    !matches!(
                        name.as_ref(),
                        "client_id"
                            | "response_type"
                            | "redirect_uri"
                            | "state"
                            | "code_challenge"
                            | "code_challenge_method"
                            | "resource"
                            | "scope"
                    )
                }));
        }
        if !includes(&client["redirect_uris"], &redirect) || !client["client_id"].is_string() {
            client = if auth.port.is_some() {
                Value::Null
            } else {
                provider.register(&redirect)?
            };
        }
        let path = format!("/{}/{}", auth.service, id());
        let action = if client.is_null() {
            "OAuth client setup"
        } else {
            "sign-in"
        };
        let message = format!(
            "{} needs {action}. Open this link locally within 10 minutes: http://{host}{path}",
            auth.service
        );
        let state = id();
        let verifier = format!("{}{}", id(), id());
        authorize
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair("code_challenge", &digest(&verifier))
            .append_pair("code_challenge_method", "S256");
        if !provider.scope.is_empty() {
            authorize
                .query_pairs_mut()
                .append_pair("scope", &provider.scope);
            if provider
                .scope
                .split_ascii_whitespace()
                .any(|s| s == "offline_access")
            {
                authorize.query_pairs_mut().append_pair("prompt", "consent");
            }
        }
        if let Some(resource) = &provider.resource {
            authorize
                .query_pairs_mut()
                .append_pair("resource", resource.as_str());
        }
        let flow = Flow {
            host,
            path,
            redirect,
            authorize,
            state,
            verifier,
            provider,
            client,
            store: auth.store.clone(),
            service: auth.service.clone(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("mcp-signin".into())
            .spawn(move || flow.serve(listener, &cancel))?;
        Ok(Self {
            message,
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

struct Flow {
    host: String,
    path: String,
    redirect: String,
    authorize: Url,
    state: String,
    verifier: String,
    provider: Provider,
    client: Value,
    store: Store,
    service: String,
}

impl Flow {
    fn serve(mut self, listener: TcpListener, stop: &AtomicBool) {
        let until = Instant::now() + Duration::from_secs(600);
        while !stop.load(Ordering::Relaxed) && Instant::now() < until {
            let (stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::park_timeout(Duration::from_millis(100));
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let mut bytes = [0; 16384];
            let Some((method, target, body)) = incoming(&stream, &self.host, &mut bytes, stop)
            else {
                continue;
            };
            if target == self.path {
                self.start(&stream, method, body);
                continue;
            }
            if method == "GET"
                && let Some(query) = target.strip_prefix("/callback?")
            {
                let params = query.as_bytes();
                if field(params, "state").as_deref() == Some(self.state.as_str())
                    && !self.client.is_null()
                    && field(params, "iss")
                        .is_none_or(|s| Url::parse(&s).ok().as_ref() == Some(&self.provider.issuer))
                {
                    drop(listener);
                    let ok = field(params, "error").is_none()
                        && field(params, "code").is_some_and(|code| {
                            !code.is_empty() && self.finish(&code, stop).is_ok()
                        });
                    respond(
                        &stream,
                        if ok {
                            "Signed in. You can close this tab."
                        } else {
                            "Sign-in failed. Request a fresh link and try again."
                        },
                        None,
                    );
                    return;
                }
            }
            respond(&stream, "Invalid or stale sign-in link.", None);
        }
    }

    fn start(&mut self, stream: &TcpStream, method: &str, body: &[u8]) {
        if self.client.is_null() {
            if method == "POST"
                && let Some(id) = field(body, "client_id").filter(|s| !s.trim().is_empty())
            {
                self.client = json!({"client_id": id.trim(), "redirect_uris":[self.redirect]});
                if let Some(secret) = field(body, "client_secret").filter(|s| !s.trim().is_empty())
                {
                    self.client["client_secret"] = secret.trim().into();
                }
            } else {
                let origin = self
                    .provider
                    .token
                    .origin()
                    .ascii_serialization()
                    .replace('&', "&amp;");
                let page = format!(
                    "<p>Register an OAuth client for {} with redirect URI <code>{}</code>.</p>\
                    <p>Only enter client credentials issued for <strong>{origin}</strong>.</p>\
                    <form method=post autocomplete=off><label>Client ID <input name=client_id required></label>\
                    <label>Client secret (optional) <input name=client_secret type=password></label>\
                    <button>Sign in</button></form>",
                    self.service, self.redirect
                );
                respond(stream, &page, None);
                return;
            }
        }
        let mut url = self.authorize.clone();
        url.query_pairs_mut()
            .append_pair("client_id", self.client["client_id"].as_str().unwrap());
        respond(stream, "", Some(&url));
    }

    fn finish(self, code: &str, stop: &AtomicBool) -> Result<()> {
        let (status, tokens) = self.provider.exchange(
            &self.client,
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", &self.verifier),
                ("redirect_uri", &self.redirect),
            ],
            Some(stop),
        )?;
        if !(200..300).contains(&status)
            || access(&tokens).is_none()
            || stop.load(Ordering::Relaxed)
        {
            return Err("OAuth code exchange failed".into());
        }
        self.store.save(&self.provider, self.client, tokens)
    }
}

fn field(bytes: &[u8], name: &str) -> Option<String> {
    let mut fields = form_urlencoded::parse(bytes).filter(|(k, _)| k == name);
    let value = fields.next()?.1;
    fields.next().is_none().then(|| value.into_owned())
}

fn incoming<'a>(
    mut stream: &TcpStream,
    host: &str,
    buf: &'a mut [u8],
    stop: &AtomicBool,
) -> Option<(&'a str, &'a str, &'a [u8])> {
    let timeout = Some(Duration::from_millis(500));
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(timeout).ok()?;
    stream.set_write_timeout(timeout).ok()?;
    let until = Instant::now() + Duration::from_secs(3);
    let mut read = |b: &mut [u8]| {
        if stop.load(Ordering::Relaxed) || Instant::now() >= until {
            return None;
        }
        let n = stream.read(b).ok()?;
        (n > 0).then_some(n)
    };
    let mut size = 0usize;
    let end = loop {
        let offset = size.saturating_sub(3);
        size += read(&mut buf[size..])?;
        if let Some(pos) = buf[offset..size].windows(4).position(|s| s == b"\r\n\r\n") {
            break offset + pos + 4;
        }
    };
    let (head, body) = buf.split_at_mut(end);
    let mut lines = std::str::from_utf8(head).ok()?.lines();
    let mut request = lines.next()?.split_ascii_whitespace();
    let method = request.next()?;
    let target = request.next()?;
    let mut valid_host = false;
    let mut form = false;
    let mut length = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        if key.eq_ignore_ascii_case("host") {
            if valid_host || !value.eq_ignore_ascii_case(host) {
                return None;
            }
            valid_host = true;
        } else if key.eq_ignore_ascii_case("origin") && method == "POST" {
            if value.strip_prefix("http://") != Some(host) {
                return None;
            }
        } else if key.eq_ignore_ascii_case("content-type") {
            form = value
                .split(';')
                .next()?
                .eq_ignore_ascii_case("application/x-www-form-urlencoded");
        } else if key.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return None;
            }
            length = Some(value.parse::<usize>().ok()?);
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            return None;
        }
    }
    if !valid_host || !(method == "GET" || (method == "POST" && form)) {
        return None;
    }
    let body = body.get_mut(..length.unwrap_or_default())?;
    let mut used = size - end;
    while used < body.len() {
        used += read(&mut body[used..])?;
    }
    Some((method, target, body))
}

fn respond(mut stream: &TcpStream, page: &str, redirect: Option<&Url>) {
    let status = match redirect {
        Some(url) => format!("303 See Other\r\nLocation: {url}"),
        None => "200 OK".into(),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\n\
        Referrer-Policy: same-origin\r\nContent-Type: text/html; charset=utf-8\r\n\
        Content-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'none'\r\n\r\n\
        <!doctype html><title>MCP hub</title>{page}"
    );
}
