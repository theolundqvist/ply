use crate::Result;
use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    sync::atomic::{AtomicBool, Ordering},
};

mod agy;
mod gateway;
mod pipe;

type Emit<'a> = dyn FnMut(&str, &str, Option<&Value>) -> Result<()> + 'a;

pub fn turn(req: &Value, cancel: &AtomicBool, emit: &mut Emit<'_>) -> Result<Value> {
    check(cancel)?;
    let model = match field(req, "model")? {
        "neon" => return agy::turn(req, cancel, emit),
        "astra" => "openai-codex/gpt-6.3-astra",
        "sol" => "openai-codex/gpt-6.2-sol",
        "opus" => "anthropic/claude-opus-5-5",
        "fable" => "anthropic/claude-fable-5-2",
        model => return Err(format!("unknown model: {model}").into()),
    };
    gateway::turn(model, req, cancel, emit)
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err("provider turn cancelled".into());
    }
    Ok(())
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing provider field: {name}").into())
}

fn messages(req: &Value) -> Result<&[Value]> {
    req["messages"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "missing provider messages".into())
}

fn previous_request(message: &Value) -> Option<Value> {
    message
        .get("previous_request")
        .map(|usage| json!({"type":"text","text":format!("[Plywake previous request: {usage}]")}))
}

fn count(v: &Value) -> u64 {
    v.as_u64().unwrap_or_default()
}

fn usage(answer: &mut Value, tokens: Value, emit: &mut Emit<'_>) -> Result<()> {
    emit("usage", "", Some(&tokens))?;
    answer["usage"] = tokens;
    Ok(())
}

fn media(item: &Value, acp: bool, cancel: &AtomicBool) -> Result<Value> {
    let mime = field(item, "mime")?;
    let kind = match mime.split_once('/') {
        Some(("image", _)) => "image",
        Some(("audio", _)) if acp => "audio",
        Some(("video", _) | ("application", "pdf")) if acp => "resource",
        _ => return Err(format!("unsupported provider attachment: {mime}").into()),
    };
    let data = if let Some(data) = item["data"].as_str() {
        data.to_owned()
    } else {
        encode_file(field(item, "path")?, cancel)?
    };
    if kind == "resource" {
        let uri = format!("plywake://attachments/{}", crate::id());
        let mut block = json!({"type":"resource", "resource":{"uri":uri,"mimeType":mime}});
        block["resource"]["blob"] = Value::String(data);
        Ok(block)
    } else {
        let mut block = json!({"type":kind,"mimeType":mime});
        block["data"] = Value::String(data);
        Ok(block)
    }
}

fn encode_file(path: &str, cancel: &AtomicBool) -> Result<String> {
    let mut file = File::open(path).map_err(|e| format!("attachment {path}: {e}"))?;
    let len = file.metadata()?.len() as usize;
    let mut encoder = EncoderWriter::new(Vec::with_capacity(len.div_ceil(3) * 4), &STANDARD);
    let mut buf = [0; 8192];
    loop {
        check(cancel)?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        encoder.write_all(&buf[..n])?;
    }
    Ok(String::from_utf8(encoder.finish()?)?)
}
