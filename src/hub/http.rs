use super::{oauth::Auth, *};
use curl::easy::{Easy, List};
use std::{
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) struct Client {
    url: String,
    headers: Vec<String>,
    auth: Option<Auth>,
    session: Mutex<Option<Arc<Session>>>,
    connection: Mutex<Option<Easy>>,
    next: AtomicU64,
}
struct Session {
    id: Option<String>,
    version: String,
}
#[derive(Default)]
struct Response {
    status: u32,
    session: Option<String>,
    challenge: String,
    reply: Value,
}

#[derive(Default)]
struct Events {
    line: Vec<u8>,
    data: Vec<u8>,
}
impl Events {
    fn push(&mut self, chunk: &[u8], id: u64) -> Result<Option<Value>> {
        for part in chunk.split_inclusive(|&c| c == b'\n') {
            self.line.extend_from_slice(part);
            if self.line.last() != Some(&b'\n') {
                continue;
            }
            self.line.pop();
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            if self.line.is_empty() && !self.data.is_empty() {
                let event: Value = serde_json::from_slice(&self.data)?;
                self.data.clear();
                if event["id"] == id && event.get("method").is_none() {
                    return Ok(Some(event));
                }
            } else if let Some(data) = self.line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                if !data.is_empty() {
                    self.data.extend_from_slice(data);
                    self.data.push(b'\n');
                }
            }
            self.line.clear();
        }
        Ok(None)
    }
}

impl Client {
    pub(super) fn new(name: &str, config: &Value, legacy: bool) -> Result<Self> {
        let url = url::Url::parse(config["url"].as_str().unwrap())?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("Invalid MCP HTTP endpoint".into());
        }
        let mut headers = Vec::new();
        let mut explicit = false;
        if let Some(map) = config["headers"].as_object() {
            for (key, v) in map {
                let Ok(value) = expand(v.as_str().ok_or("Invalid MCP header")?) else {
                    continue;
                };
                if !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                    || value.contains(['\n', '\r', '\0'])
                    || matches!(
                        key.to_ascii_lowercase().as_str(),
                        "host"
                            | "content-length"
                            | "transfer-encoding"
                            | "mcp-session-id"
                            | "mcp-protocol-version"
                    )
                {
                    return Err("Invalid MCP HTTP header".into());
                }
                explicit |= key.eq_ignore_ascii_case("authorization");
                headers.push(format!("{key}: {value}"));
            }
        }
        let port = config["oauthCallbackPort"]
            .as_u64()
            .map(u16::try_from)
            .transpose()?;
        let auth = if explicit {
            None
        } else {
            Some(Auth::new(name, url.as_str(), port, legacy)?)
        };
        Ok(Self {
            url: url.into(),
            headers,
            auth,
            session: Mutex::new(None),
            connection: Mutex::new(None),
            next: AtomicU64::new(1),
        })
    }

    fn post(
        &self,
        session: Option<&Session>,
        body: &[u8],
        id: u64,
        token: Option<&str>,
    ) -> Result<Response> {
        let mut easy = self
            .connection
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(Easy::new);
        easy.reset();
        easy.url(&self.url)?;
        easy.timeout(timeout())?;
        easy.post_fields_copy(body)?;
        let mut headers = List::new();
        headers.append("Content-Type: application/json")?;
        headers.append("Accept: application/json, text/event-stream")?;
        headers.append("Expect:")?;
        for h in &self.headers {
            headers.append(h)?;
        }
        if let Some(token) = token {
            if token.contains(['\r', '\n', '\0']) {
                return Err("Invalid OAuth bearer".into());
            }
            headers.append(&format!("Authorization: Bearer {token}"))?;
        }
        if let Some(session) = session {
            headers.append(&format!("MCP-Protocol-Version: {}", session.version))?;
            if let Some(s) = &session.id {
                headers.append(&format!("Mcp-Session-Id: {s}"))?;
            }
        }
        easy.http_headers(headers)?;
        let sse = Cell::new(false);
        let mut response = Response::default();
        let mut events = Events::default();
        let mut buf = Vec::new();
        let mut event = None;
        let performed =
            {
                let mut transfer = easy.transfer();
                transfer.header_function(|line| {
                    if let Some((key, value)) = std::str::from_utf8(line)
                        .ok()
                        .and_then(|s| s.split_once(':'))
                    {
                        let value = value.trim();
                        if key.eq_ignore_ascii_case("content-type") {
                            sse.set(value.split(';').next().is_some_and(|s| {
                                s.trim().eq_ignore_ascii_case("text/event-stream")
                            }));
                        }
                        if key.eq_ignore_ascii_case("www-authenticate") {
                            response.challenge = value.to_owned();
                        }
                        if key.eq_ignore_ascii_case("mcp-session-id")
                            && !value.is_empty()
                            && value.bytes().all(|b| b.is_ascii_graphic())
                        {
                            response.session = Some(value.to_owned());
                        }
                    }
                    true
                })?;
                transfer.write_function(|chunk| {
                    if sse.get() {
                        match events.push(chunk, id) {
                            Ok(None) => (),
                            done => {
                                event = Some(done);
                                return Ok(0);
                            }
                        }
                    } else {
                        buf.extend_from_slice(chunk);
                    }
                    Ok(chunk.len())
                })?;
                transfer.perform()
            };
        if let Err(e) = performed
            && !(e.is_write_error() && event.is_some())
        {
            return Err(format!("MCP HTTP transport: {e}").into());
        }
        response.status = easy.response_code()?;
        *self.connection.lock().unwrap() = Some(easy);
        if id != 0 && (200..300).contains(&response.status) {
            response.reply = match event {
                Some(e) => e?.ok_or("No MCP result in event stream")?,
                None => serde_json::from_slice(&buf).map_err(|_| "Invalid MCP HTTP response")?,
            };
            if response.reply["id"] != id {
                return Err("MCP response ID mismatch".into());
            }
        }
        Ok(response)
    }

    fn send(&self, session: Option<&Session>, method: &str, params: Value) -> Result<Response> {
        let mut msg = json!({"jsonrpc":"2.0","method":method});
        let id = if method == "notifications/initialized" {
            0
        } else {
            self.next.fetch_add(1, Ordering::Relaxed)
        };
        if id != 0 {
            msg["id"] = id.into();
        }
        msg["params"] = params;
        let body = serde_json::to_vec(&msg)?;
        let token = self.auth.as_ref().map(Auth::token).transpose()?.flatten();
        let mut r = self.post(session, &body, id, token.as_deref())?;
        if r.status == 401
            && let Some(auth) = &self.auth
        {
            let fresh = auth.unauthorized(&r.challenge, token.as_deref())?;
            if method == "tools/call" {
                return Err("Authorization renewed. Retry the MCP call.".into());
            }
            r = self.post(session, &body, id, Some(&fresh))?;
        }
        if !(200..300).contains(&r.status) && !(r.status == 404 && session.is_some()) {
            return Err(format!("MCP {method}: HTTP {}", r.status).into());
        }
        Ok(r)
    }
    fn session(&self) -> Result<Arc<Session>> {
        let mut slot = self.session.lock().unwrap();
        if let Some(s) = &*slot {
            return Ok(s.clone());
        }
        let init = self.send(None, "initialize", initialize())?;
        let version = protocol(&result(init.reply)?)?.to_owned();
        let session = Arc::new(Session {
            id: init.session,
            version,
        });
        if self
            .send(Some(&session), "notifications/initialized", json!({}))?
            .status
            == 404
        {
            return Err("MCP initialization session expired".into());
        }
        *slot = Some(session.clone());
        Ok(session)
    }
    pub(super) fn request(&self, method: &str, params: Value) -> Result<Value> {
        let session = self.session()?;
        let r = self.send(Some(&session), method, params)?;
        if r.status == 404 {
            let mut slot = self.session.lock().unwrap();
            if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &session)) {
                slot.take();
            }
            return Err("MCP session expired. Retry the request.".into());
        }
        result(r.reply)
    }
}

#[test]
fn mcp_transport_supports_https() {
    assert!(curl::Version::get().protocols().any(|p| p == "https"));
}
