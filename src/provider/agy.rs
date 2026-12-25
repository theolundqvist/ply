use super::{
    Emit, Result, Session, check, count, field, media, messages, omitted, pipe::Pipe,
    previous_request, usage,
};
use crate::process_group::{self, Group};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

#[derive(Default)]
struct Attempt {
    unavailable: bool,
    exhausted: bool,
    missing: bool,
    active: bool,
}

fn exhausted(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("resource_exhausted")
        || lower.contains("resource exhausted")
        || (lower.contains("quota")
            && [
                "exhaust",
                "exceed",
                "depleted",
                "reached",
                "out of quota",
                "no remaining",
            ]
            .iter()
            .any(|s| lower.contains(s)))
}

struct Acp<'a> {
    pipe: Pipe<'a>,
    profile: &'a str,
    next_id: u64,
    steering: Option<&'a str>,
    steered: bool,
    handoff: bool,
    attempt: &'a mut Attempt,
}

impl Acp<'_> {
    fn call(
        &mut self,
        method: &str,
        params: Value,
        mut on_update: impl FnMut(&mut Value) -> Result<()>,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut request = json!({"jsonrpc":"2.0","id":id,"method":method});
        request["params"] = params;
        self.pipe.send(&request)?;
        let mut checked = None;
        let mut steering = self
            .steering
            .take()
            .zip(request["params"]["sessionId"].as_str().map(str::to_owned));
        drop(request);
        while let Some(line) = self.pipe.line_with(|pipe|{
            if let Some((agent,session))=&steering {
                let version=crate::daemon::work_version();
                if checked!=Some(version) {
                    checked=Some(version);
                    if crate::db()?.prepare("SELECT 1 FROM inbox WHERE agent=? AND mode='steer' AND state='pending' LIMIT 1")?.exists([agent])? {
                        pipe.send(&json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}))?;
                        self.steered=true;
                        self.attempt.active=true;
                        steering=None;
                    }
                }
            }
            Ok(())
        })? {
            if line.trim_ascii().is_empty() {
                continue;
            }
            let mut packet: Value = serde_json::from_slice(line)
                .map_err(|e| format!("invalid agy ACP packet during {method}: {e}"))?;
            if let Some(incoming) = packet["method"].as_str() {
                if incoming == "session/update" {
                    self.attempt.active |= method == "session/prompt";
                    on_update(&mut packet["params"])?;
                } else if !packet["id"].is_null() {
                    let mut reply = json!({"jsonrpc":"2.0","id":packet["id"]});
                    if incoming == "session/request_permission" && self.handoff {
                        reply["result"] = json!({"outcome":{"outcome":"cancelled"}});
                    } else if incoming == "session/request_permission" {
                        self.attempt.active = true;
                        let choice = packet["params"]["options"].as_array().and_then(|choices| {
                            choices.iter().find(|c| {
                                matches!(c["kind"].as_str(), Some("allow_once" | "allow_always"))
                            })
                        });
                        let outcome = match choice {
                            Some(c) => {
                                json!({"outcome":"selected","optionId":field(c,"optionId")?})
                            }
                            None => json!({"outcome":"cancelled"}),
                        };
                        reply["result"] = json!({"outcome":outcome});
                    } else {
                        reply["error"] = json!({"code":-32601,"message":"Method not found"});
                    }
                    self.pipe.send(&reply)?;
                }
                continue;
            }
            if packet["id"] != id {
                continue;
            }
            if let Some(error) = packet.get("error") {
                let detail = error["data"]["message"]
                    .as_str()
                    .or_else(|| error["message"].as_str())
                    .unwrap_or("unknown ACP error");
                let lower = detail.to_ascii_lowercase();
                self.attempt.exhausted = [error, &error["data"], &error["data"]["error"]]
                    .iter()
                    .any(|e| ["code", "status", "reason", "message"].iter()
                        .any(|key| e[*key].as_str().is_some_and(exhausted)));
                self.attempt.unavailable = [
                    "not logged in", "not authenticated", "auth required", "authentication required",
                    "unauthenticated", "login required", "sign in",
                ]
                .iter()
                .any(|s| lower.contains(s));
                self.attempt.missing = matches!(method, "session/load" | "session/resume")
                    && !self.attempt.exhausted
                    && !self.attempt.unavailable
                    && (error["code"] == -32002 || lower.contains("not found")
                        || lower.contains("does not exist") || lower.contains("unknown session"));
                return Err(
                    format!("{} {method} ({}): {detail}", self.profile, error["code"]).into(),
                );
            }
            return Ok(packet["result"].take());
        }
        self.attempt.unavailable = method != "session/prompt";
        let profile = self.profile;
        Err(format!(
            "{profile} closed during {method}; check {profile} acp --login and CLI version"
        )
        .into())
    }

    fn configure(
        &mut self,
        session: &str,
        options: &mut Value,
        category: &str,
        value: &str,
    ) -> Result<()> {
        let option = |options: &Value| {
            options["configOptions"]
                .as_array()
                .and_then(|items| items.iter().position(|o| o["category"] == category))
        };
        let Some(index) = option(options) else {
            if category != "model" {
                return Ok(());
            }
            return Err(format!("{} does not advertise model selection", self.profile).into());
        };
        let current = &options["configOptions"][index];
        let value = if category == "thought_level"
            && let Some(choices) = current["options"].as_array()
        {
            let levels = choices
                .iter()
                .flat_map(|o| {
                    o["options"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_else(|| std::slice::from_ref(o))
                })
                .filter_map(|o| o["value"].as_str());
            let Some(level) = super::effort(value, levels) else {
                return Ok(());
            };
            level
        } else {
            value
        };
        if current["currentValue"] == value {
            return Ok(());
        }
        let next = self.call(
            "session/set_config_option",
            json!({"sessionId":session,"configId":field(current,"id")?,"value":value}),
            |_| Ok(()),
        )?;
        if !option(&next).is_some_and(|i| next["configOptions"][i]["currentValue"] == value) {
            return Err(format!("{} did not accept {category} {value}", self.profile).into());
        }
        *options = next;
        Ok(())
    }
}

fn command(profile: &str, req: &Value) -> Result<Command> {
    let home = crate::home();
    let path = env::var_os("PATH").unwrap_or_default();
    let bin = env::join_paths(std::iter::once(home.join("bin")).chain(env::split_paths(&path)))?;
    let mut cmd = super::agy_command(profile);
    if let Some(group) = Group::agent(field(req, "agent")?) {
        process_group::attach(&mut cmd, &group);
    }
    cmd.args(["acp", "--stdio"]);
    if req["handoff"] != true {
        cmd.arg("--dangerously-skip-permissions");
    }
    cmd.current_dir(field(req, "cwd")?)
        .env("PLY_AGENT", field(req, "agent")?)
        .env("PLY_HOME", home)
        .env("PATH", bin)
        .env_remove("PLY_DISPLAY_FILE");
    if let Some(path) = req["display_file"].as_str() {
        cmd.env("PLY_DISPLAY_FILE", path);
    }
    Ok(cmd)
}

// AGY ACP rejects prompts whose decoded inline media exceeds 30 MB.
const INLINE_MEDIA_BUDGET: usize = 28 * 1024 * 1024;

fn raw_media_size(item: &Value) -> usize {
    match item["data"].as_str() {
        Some(data) => data.len().div_ceil(4) * 3,
        None => item["path"]
            .as_str()
            .and_then(|path| std::fs::metadata(path).ok())
            .map_or(0, |meta| meta.len() as usize),
    }
}

fn prompt(req: &Value, history: &[Value], resume: bool, cancel: &AtomicBool) -> Result<Value> {
    prompt_with_budget(req, history, resume, INLINE_MEDIA_BUDGET, cancel)
}

fn prompt_with_budget(
    req: &Value,
    history: &[Value],
    resume: bool,
    budget: usize,
    cancel: &AtomicBool,
) -> Result<Value> {
    let start = if resume {
        history
            .len()
            .saturating_sub(req["new_messages"].as_u64().unwrap_or(1) as usize)
    } else {
        0
    };
    let slice = &history[start..];
    let sizes: Vec<usize> = slice
        .iter()
        .flat_map(|m| m["media"].as_array().into_iter().flatten())
        .map(raw_media_size)
        .collect();
    let mut keep = vec![false; sizes.len()];
    let mut remaining = budget;
    for (i, &size) in sizes.iter().enumerate().rev() {
        if size <= remaining {
            keep[i] = true;
            remaining -= size;
        }
    }
    let mut blocks = Vec::new();
    let mut media_index = 0;
    for m in slice {
        check(cancel)?;
        let text = m["content"].as_str().unwrap_or_default();
        match field(m, "role")? {
            "user" => if !text.is_empty() { blocks.push(json!({"type":"text","text":text})); },
            "assistant" => {
                let mut history = format!("[Prior assistant response]\n{text}");
                if let Some(calls) = m["calls"].as_array().filter(|calls| !calls.is_empty()) {
                    history.push_str("\n[Prior tool calls]\n");
                    history.push_str(&serde_json::to_string(calls)?);
                }
                blocks.push(json!({"type":"text","text":history}));
            }
            "tool" => blocks.push(json!({"type":"text", "text":format!("[Prior result for {} {}]\n{text}",field(m,"name")?,field(m,"id")?)})),
            other => return Err(format!("unknown agy message role: {other}").into()),
        }
        if let Some(items) = m["media"].as_array() {
            for item in items {
                blocks.push(if keep[media_index] {
                    media(item, true, cancel)?
                } else {
                    omitted(item)
                });
                media_index += 1;
            }
        }
        blocks.extend(previous_request(m));
    }
    if blocks.is_empty() {
        return Err("empty agy prompt".into());
    }
    Ok(Value::Array(blocks))
}

fn content(block: &Value, text: &mut String, emit: &mut Emit<'_>) -> Result<()> {
    match field(block, "type")? {
        "text" => {
            let delta = block["text"].as_str().ok_or("invalid agy text delta")?;
            text.push_str(delta);
            emit("delta", delta, None)?;
        }
        "image" | "audio" => {
            let media = json!({"mime":field(block,"mimeType")?,"data":field(block,"data")?});
            emit("media", "Antigravity attachment", Some(&media))?;
        }
        "resource_link" => {
            let uri = field(block, "uri")?;
            let link =
                json!({"mime":block["mimeType"],"uri":uri,"path":uri.strip_prefix("file://")});
            emit("media", block["name"].as_str().unwrap_or(uri), Some(&link))?;
        }
        "resource" => {
            let resource = &block["resource"];
            if let Some(body) = resource["text"].as_str() {
                text.push_str(body);
                emit("delta", body, None)?;
            } else {
                let media = json!({"mime":resource["mimeType"],"data":field(resource,"blob")?,"uri":resource["uri"]});
                emit("media", "Antigravity resource", Some(&media))?;
            }
        }
        _ => (),
    }
    Ok(())
}

#[derive(Default)]
struct ToolTimes {
    started: HashMap<String, Instant>,
    observed: serde_json::Map<String, Value>,
}

fn update(
    u: &mut Value,
    text: &mut String,
    times: &mut ToolTimes,
    emit: &mut Emit<'_>,
) -> Result<()> {
    match u["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => content(&u["content"], text, emit)?,
        Some("tool_call" | "tool_call_update") => {
            if let Some(obj) = u.as_object_mut() {
                obj.remove("_meta");
            }
            if let Some(id) = u["toolCallId"].as_str() {
                if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                    if let Some((id, start)) = times.started.remove_entry(id) {
                        let elapsed = json!(start.elapsed().as_millis());
                        times.observed.insert(id, elapsed.clone());
                        u["observed_tool_ms"] = elapsed;
                    }
                } else if u["sessionUpdate"] == "tool_call" {
                    times.started.insert(id.into(), Instant::now());
                }
            }
            let title = u["title"]
                .as_str()
                .or_else(|| u["name"].as_str())
                .or_else(|| u["toolCallId"].as_str())
                .unwrap_or("Antigravity tool");
            if u["sessionUpdate"] == "tool_call" {
                emit("tool_call", title, Some(u))?;
            }
            if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                emit("tool_result", title, Some(u))?;
            } else if u["sessionUpdate"] == "tool_call_update" {
                emit("activity", title, Some(u))?;
            }
        }
        Some("plan") => emit("activity", "Antigravity plan", Some(u))?,
        Some("usage_update") => emit("activity", "Context usage", Some(u))?,
        _ => (),
    }
    Ok(())
}

fn token_counts(u: &Value) -> Value {
    let cached = count(&u["cachedReadTokens"]);
    let write = count(&u["cachedWriteTokens"]);
    let reasoning = count(&u["thoughtTokens"]);
    let mut input = count(&u["inputTokens"]);
    let mut output = count(&u["outputTokens"]);
    let extra = count(&u["totalTokens"]).saturating_sub(input + output);
    // Some ACP servers include cache reads and/or thought tokens in their buckets.
    if extra == cached + write || extra == cached + write + reasoning {
        input += cached + write;
    }
    if count(&u["totalTokens"]) == input + output + reasoning {
        output += reasoning;
    }
    json!({"input":u["inputTokens"].as_u64().map(|_| input),
        "output":u["outputTokens"].as_u64().map(|_| output),
        "cached":u["cachedReadTokens"],"cache_write":u["cachedWriteTokens"],
        "reasoning":u["thoughtTokens"]})
}

struct Turn<'a> {
    db: &'a crate::Connection,
    model: &'a str,
    req: &'a Value,
    saved: Option<&'a Session>,
    cancel: &'a AtomicBool,
}

pub(super) fn turn(
    db: &crate::Connection,
    model: &str,
    mut profiles: impl Iterator<Item = String>,
    req: &Value,
    saved: Option<&Session>,
    cancel: &AtomicBool,
    emit: &mut Emit<'_>,
) -> Result<Value> {
    let Some(mut profile) = profiles.next() else {
        crate::quota::refresh();
        return Err("Antigravity quota exhausted for all profiles".into());
    };
    let turn = Turn {
        db,
        model,
        req,
        saved,
        cancel,
    };
    loop {
        let mut attempt = Attempt::default();
        let result = run(&turn, &profile, &mut attempt, emit);
        if attempt.exhausted {
            crate::quota::agy_exhausted(db, &profile)?;
        }
        if result.is_ok() || attempt.active || !(attempt.exhausted || attempt.unavailable) {
            return result;
        }
        let Some(next) = profiles.next() else {
            return result;
        };
        check(cancel)?;
        if let Some(path) = req["display_file"].as_str()
            && std::fs::metadata(path)?.len() != 0
        {
            return result;
        }
        if db
            .prepare_cached(
                "SELECT 1 FROM events WHERE agent=?1 AND kind NOT IN ('session','user')
             AND seq>(SELECT max(seq) FROM events WHERE agent=?1 AND kind='delivery') LIMIT 1",
            )?
            .exists([field(req, "agent")?])?
        {
            return result;
        }
        profile = next;
    }
}

fn run(
    turn: &Turn<'_>,
    profile: &str,
    attempt: &mut Attempt,
    emit: &mut Emit<'_>,
) -> Result<Value> {
    let Turn {
        db,
        model,
        req,
        saved,
        cancel,
    } = *turn;
    let mut existing = saved.filter(|s| {
        !s.id.is_empty()
            && (s.profile == profile
                || (matches!(
                    (s.profile.as_str(), profile),
                    ("agy", "agy2") | ("agy2", "agy")
                ) && super::agy2_shared()))
    });
    let mut command = command(profile, req)?;
    attempt.unavailable = true;
    let mut client = Acp {
        pipe: Pipe::spawn(&mut command, cancel)?,
        profile,
        next_id: 0,
        steering: None,
        steered: false,
        handoff: req["handoff"] == true,
        attempt,
    };
    let init = client.call("initialize",json!({"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"ply","version":env!("CARGO_PKG_VERSION")}}), |_| Ok(()))?;
    client.attempt.unavailable = false;
    let caps = &init["agentCapabilities"];
    if init["protocolVersion"] != 1
        || caps["_meta"]["antigravity"]["systemPrompt"]["append"] != true
    {
        return Err(format!("upgrade {profile}: ACP v1 systemPrompt.append is required").into());
    }
    let agent = field(req, "agent")?;
    let append = field(req, "system")?;
    let cwd = field(req, "cwd")?;
    let open = || json!({"cwd":cwd,"mcpServers":[],"_meta":{"antigravity":{"systemPrompt":{"append":append}}}});
    let mut opened = if let Some(s) = existing
        && (caps["sessionCapabilities"]["resume"].is_object() || caps["loadSession"] == true)
    {
        let method = if caps["sessionCapabilities"]["resume"].is_object() {
            "session/resume"
        } else {
            "session/load"
        };
        let mut params = open();
        params["sessionId"] = s.id.as_str().into();
        match client.call(method, params, |_| Ok(())) {
            Err(_) if client.attempt.missing && !client.attempt.active => {
                existing = None;
                client.call("session/new", open(), |_| Ok(()))?
            }
            result => result?,
        }
    } else {
        existing = None;
        client.call("session/new", open(), |_| Ok(()))?
    };
    let session = match existing {
        Some(s) => s.id.clone(),
        None => field(&opened, "sessionId")?.to_owned(),
    };
    client.configure(&session, &mut opened, "mode", "default")?;
    client.configure(&session, &mut opened, "model", model)?;
    client.configure(
        &session,
        &mut opened,
        "thought_level",
        field(req, "effort")?,
    )?;
    let mut params = json!({"sessionId":session});
    // Native imports normally skip their entire transcript during replay.
    params["prompt"] =
        if existing.is_none() && saved.is_some_and(|s| s.imported && !s.id.is_empty()) {
            prompt(
                req,
                &crate::runtime::full_messages(db, agent)?,
                false,
                cancel,
            )?
        } else {
            prompt(req, messages(req)?, existing.is_some(), cancel)?
        };
    if existing.is_none_or(|s| s.profile != profile) {
        let mut marker = json!({"profile":profile});
        if existing.is_some_and(|s| s.imported) {
            marker["imported"] = true.into();
        }
        emit("session", &session, Some(&marker))?;
    }
    let mut text = String::new();
    let mut times = ToolTimes::default();
    if req["display_file"].is_string() {
        client.steering = Some(agent);
    }
    let response = client.call("session/prompt", params, |params| {
        if params["sessionId"] == session {
            update(&mut params["update"], &mut text, &mut times, emit)?;
        }
        Ok(())
    });
    if cancel.load(Ordering::Relaxed) || response.is_err() {
        client.pipe.interrupt(
            &json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}),
        );
        check(cancel)?;
    }
    let response = response?;
    client.pipe.finish(profile)?;
    let reason = field(&response, "stopReason")?;
    if exhausted(reason) {
        client.attempt.exhausted = true;
        return Err(format!("{profile} turn stopped: {reason}").into());
    }
    let mut answer = json!({"role":"assistant","calls":[],"session":session});
    answer["content"] = Value::String(text);
    let mut tokens = token_counts(&response["usage"]);
    if !times.observed.is_empty() {
        tokens["observed_tool_ms"] = Value::Object(times.observed);
    }
    usage(&mut answer, tokens, emit)?;
    match reason {
        "end_turn" => Ok(answer),
        "refusal" => {
            answer["refused"] = true.into();
            Ok(answer)
        }
        "cancelled" if client.steered => Ok(answer),
        reason => Err(format!("{profile} turn stopped: {reason}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(name: &str, raw_bytes: usize) -> Value {
        let b64_len = raw_bytes.div_ceil(3) * 4;
        json!({
            "mime": "image/png",
            "path": format!("/media/{name}.png"),
            "data": "A".repeat(b64_len),
        })
    }

    #[test]
    fn prompt_omits_oldest_media_above_inline_budget() {
        let history = vec![
            json!({"role": "user", "content": "one", "media": [image("a", 120), image("b", 120)]}),
            json!({"role": "user", "content": "two", "media": [image("c", 120), image("d", 120)]}),
        ];
        let cancel = AtomicBool::new(false);
        let blocks = prompt_with_budget(&json!({}), &history, false, 250, &cancel).unwrap();
        let blocks = blocks.as_array().unwrap();
        let images: Vec<_> = blocks.iter().filter(|b| b["type"] == "image").collect();
        let omitted: Vec<_> = blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .filter(|t| t.starts_with("[Image omitted"))
            .collect();
        assert_eq!(images.len(), 2);
        assert_eq!(omitted.len(), 2);
        assert!(omitted[0].contains("/media/a.png"));
        assert!(omitted[1].contains("/media/b.png"));
    }

    #[test]
    fn prompt_skips_oversized_single_item_without_dropping_smaller_media() {
        let history = vec![
            json!({"role": "user", "content": "small", "media": [image("ok", 100)]}),
            json!({"role": "user", "content": "huge", "media": [image("big", 500)]}),
        ];
        let cancel = AtomicBool::new(false);
        let blocks = prompt_with_budget(&json!({}), &history, false, 200, &cancel).unwrap();
        let blocks = blocks.as_array().unwrap();
        let images: Vec<_> = blocks.iter().filter(|b| b["type"] == "image").collect();
        let omitted: Vec<_> = blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .filter(|t| t.starts_with("[Image omitted"))
            .collect();
        assert_eq!(images.len(), 1);
        assert_eq!(omitted.len(), 1);
        assert!(omitted[0].contains("/media/big.png"));
    }
}
