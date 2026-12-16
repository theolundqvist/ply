use crate::{Result, home, id};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

// Resolve on the agent host, never on the machine displaying the chat.
pub(crate) fn read_text(req: &Value) -> Result<Value> {
    use std::os::unix::fs::OpenOptionsExt;
    const LIMIT: u64 = 512 * 1024;
    let name = req["path"]
        .as_str()
        .filter(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
        .ok_or("Invalid file path")?;
    let path = if let Some(relative) = name.strip_prefix("~/") {
        std::path::PathBuf::from(std::env::var_os("HOME").ok_or("Missing home directory")?)
            .join(relative)
    } else if Path::new(name).is_absolute() {
        name.into()
    } else {
        return Err("Expected an absolute host path".into());
    };
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("Expected a regular file".into());
    }
    let mut bytes = vec![];
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err("File exceeds 512 KiB".into());
    }
    if bytes.contains(&0) {
        return Err("Cannot preview binary files".into());
    }
    Ok(Value::String(
        String::from_utf8(bytes).map_err(|_| "Expected UTF-8 text")?,
    ))
}

pub fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "m4v" => "video/mp4",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "csv" => "text/csv",
        "html" => "text/html",
        _ => "application/octet-stream",
    }
}
pub fn transfer(q: &Value) -> Result<Value> {
    let dir = home().join("media");
    fs::create_dir_all(&dir)?;
    let offset = q["offset"].as_u64().unwrap_or_default();
    if q["op"] == "upload" {
        let source = Path::new(q["name"].as_str().ok_or("expected file name")?);
        let key = if let Some(token) = q["token"].as_str() {
            if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("invalid upload token".into());
            }
            token.to_string()
        } else {
            id()
        };
        let temp = dir.join(format!("{key}.part"));
        let data = STANDARD.decode(q["base64"].as_str().ok_or("missing upload data")?)?;
        let mut file = fs::OpenOptions::new()
            .create_new(q["token"].is_null())
            .append(true)
            .open(&temp)?;
        file.lock()?;
        if file.metadata()?.len() != offset {
            return Err("upload cursor mismatch".into());
        }
        file.write_all(&data)?;
        if q["final"] == true {
            file.sync_all()?;
            let mut path = dir.join(&key);
            if let Some(ext) = source.extension() {
                path.set_extension(ext);
            }
            fs::rename(temp, &path)?;
            return Ok(
                json!({"path":path,"mime":mime(source),"name":source.file_name().and_then(|s|s.to_str())}),
            );
        }
        return Ok(json!({"token":key,"offset":offset+data.len() as u64}));
    }
    let path = Path::new(q["path"].as_str().ok_or("missing media path")?);
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    if offset > size {
        return Err("past end of file".into());
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut data = vec![0; (size - offset).min(384 * 1024) as usize];
    file.read_exact(&mut data)?;
    Ok(
        json!({"offset":offset+data.len() as u64,"size":size,"base64":STANDARD.encode(&data),"mime":mime(path)}),
    )
}
