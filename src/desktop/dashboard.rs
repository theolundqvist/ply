//! Dashboard sources are regular host files, not commands or desktop-local paths.
use crate::{Result, Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, os::unix::fs::OpenOptionsExt, path::Path};

const LIMIT: u64 = 512 * 1024;

pub(crate) fn path(name: &str) -> Result<&Path> {
    let path = Path::new(name);
    if !path.is_absolute()
        || path.extension().is_none_or(|e| e != "json")
        || name.chars().any(char::is_control)
    {
        return Err("expected an absolute path to a host .json file".into());
    }
    Ok(path)
}

pub(crate) fn read(req: &Value) -> Result<Value> {
    let path = path(req["path"].as_str().ok_or("missing dashboard path")?)?;
    // Check the opened file, not just the name. A producer can atomically replace
    // it at any time, and opening a FIFO must not stall the desktop bridge.
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("expected a regular dashboard file".into());
    }
    let mut bytes = vec![];
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err("dashboard exceeds 512 KiB".into());
    }
    let revision = format!("{:x}", Sha256::digest(&bytes));
    if req["revision"] == revision {
        return Ok(Value::Null);
    }
    let document: Value = serde_json::from_slice(&bytes)?;
    if document["version"] != 1 || !document["groups"].is_array() || !document["title"].is_string()
    {
        return Err("expected a version 1 dashboard with title and groups".into());
    }
    Ok(json!({"revision":revision,"document":document}))
}
