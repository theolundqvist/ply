use crate::Result;
use base64::{Engine, engine::general_purpose::STANDARD, write::EncoderWriter};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Write},
    sync::atomic::{AtomicBool, Ordering},
};

mod agy;
mod auto;
pub use auto::auto_effort;
mod gateway;
pub(crate) use gateway::{ContextOverflow, judge, session_title};
pub(crate) mod omp;
pub(crate) use omp::command as omp_command;
mod pipe;
mod profiles;
pub(crate) use profiles::{agy_command, agy_directory, agy_profiles, agy2_shared, login_agy};

pub(crate) struct Session {
    pub profile: String,
    pub id: String,
    pub imported: bool,
}

type Emit<'a> = dyn FnMut(&str, &str, Option<&Value>) -> Result<()> + 'a;

fn acp_route(route: &str) -> Option<(&'static str, &str)> {
    match route.split_once('/')? {
        ("antigravity-cli", model) => Some(("agy", model)),
        ("agy2", model) => Some(("agy2", model)),
        _ => None,
    }
}

pub fn acp_profile(model: &str) -> Option<&'static str> {
    acp_route(crate::catalog::route(model)).map(|(profile, _)| profile)
}

pub fn effort<'a>(requested: &str, levels: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let order = [
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "persistent",
    ];
    let rank = |level: &str| order.iter().position(|&s| s == level);
    let target = rank(requested)?;
    // Match OMP: prefer the highest supported level at or below the request.
    levels
        .filter_map(|level| Some((rank(level)?, level)))
        .min_by_key(|&(i, _)| (i > target, i.abs_diff(target)))
        .map(|(_, level)| level)
}

pub fn turn(
    db: &crate::Connection,
    req: &Value,
    session: Option<&Session>,
    cancel: &AtomicBool,
    emit: &mut Emit<'_>,
) -> Result<Value> {
    check(cancel)?;
    let model = crate::catalog::route(field(req, "model")?);
    if let Some((profile, id)) = acp_route(model) {
        let sticky = session
            .map(|s| s.profile.as_str())
            .or((profile == "agy2").then_some(profile));
        let profiles = profiles::candidates(db, sticky)?;
        return agy::turn(db, id, profiles, req, session, cancel, emit);
    }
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
        .map(|usage| json!({"type":"text","text":format!("[Ply previous turn: {usage}]")}))
}

fn count(v: &Value) -> u64 {
    v.as_u64().unwrap_or_default()
}

fn usage(answer: &mut Value, tokens: Value, emit: &mut Emit<'_>) -> Result<()> {
    emit("usage", "", Some(&tokens))?;
    answer["usage"] = tokens;
    Ok(())
}

fn omitted(item: &Value) -> Value {
    let kind = if item["mime"]
        .as_str()
        .is_some_and(|m| m.starts_with("image/"))
    {
        "Image"
    } else {
        "Media"
    };
    let text = match item["path"].as_str() {
        Some(path) => format!(
            "[{kind} omitted from this request to stay under the provider size limit. Reopen with: ply file inspect {path}]"
        ),
        None => {
            format!("[{kind} omitted from this request to stay under the provider size limit.]")
        }
    };
    json!({"type":"text","text":text})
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
    // Older snapshots and imported inline images can carry a filename-derived MIME.
    let mut header = [0; 12];
    let mime = if kind == "image"
        && let Some(prefix) = data.as_bytes().get(..16)
        && STANDARD.decode_slice(prefix, &mut header) == Ok(header.len())
    {
        crate::media::image_type(&header).unwrap_or(mime)
    } else {
        mime
    };
    if kind == "resource" {
        let uri = format!("ply://attachments/{}", crate::id());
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
