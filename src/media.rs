use crate::{Result, home, id};
use base64::{Engine, engine::general_purpose::STANDARD, read::DecoderReader};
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
    Ok(Value::String(utf8(file, LIMIT)?))
}

fn utf8(file: fs::File, limit: u64) -> Result<String> {
    let mut bytes = vec![];
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("File exceeds {} KiB", limit / 1024).into());
    }
    if bytes.contains(&0) {
        return Err("Cannot preview binary files".into());
    }
    Ok(String::from_utf8(bytes).map_err(|_| "Expected UTF-8 text")?)
}

pub(crate) fn prompts() -> Result<Value> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let uid = unsafe { libc::geteuid() };
    let trusted = |m: &fs::Metadata| m.uid() == uid && m.mode() & 0o022 == 0;
    let dir = home().join("prompts");
    let meta = match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!([])),
        meta => meta?,
    };
    if !meta.is_dir() || !trusted(&meta) {
        return Err("Prompts folder must be a directory only you can write".into());
    }
    let mut entries = vec![];
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".md"))
            .filter(|n| !n.is_empty() && !n.starts_with('.'))
        {
            entries.push((name.to_owned(), path.clone(), entry.metadata()?));
        }
    }
    if entries.len() > 200 {
        return Err("Keep at most 200 prompts".into());
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut budget: usize = 1024 * 1024;
    let mut out = vec![];
    for (name, path, link) in entries {
        let text: Result<String> = if link.uid() != uid || !(link.is_symlink() || link.is_file()) {
            Err("Not a file you own".into())
        } else {
            fs::File::options()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
                .open(&path)
                .map_err(Into::into)
                .and_then(|file| {
                    let meta = file.metadata()?;
                    if !meta.is_file() || !trusted(&meta) {
                        return Err("Not a file only you can write".into());
                    }
                    let text = utf8(file, 256 * 1024)?;
                    budget = budget
                        .checked_sub(text.len())
                        .ok_or("Prompts exceed 1 MiB in total")?;
                    Ok(text)
                })
        };
        out.push(match text {
            Ok(text) => json!({"name": name, "text": text}),
            Err(e) => json!({"name": name, "error": e.to_string()}),
        });
    }
    Ok(out.into())
}

pub(crate) fn image_type(header: &[u8]) -> Option<&'static str> {
    use imagesize::ImageType;
    match imagesize::image_type(header).ok()? {
        ImageType::Jpeg => Some("image/jpeg"),
        ImageType::Png => Some("image/png"),
        ImageType::Gif => Some("image/gif"),
        ImageType::Webp => Some("image/webp"),
        _ => None,
    }
}

pub(crate) fn image_file(path: &Path) -> Result<&'static str> {
    let mut header = [0; 12];
    let mut file = fs::File::open(path)?;
    file.read_exact(&mut header)?;
    image_type(&header).ok_or_else(|| {
        format!(
            "Unsupported image: {}. Expected PNG, JPEG, GIF or WebP.",
            path.display()
        )
        .into()
    })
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

fn svg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    use xmlparser::{Token, Tokenizer};
    let text = std::str::from_utf8(bytes)
        .unwrap_or_else(|e| std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap());
    let length = |s: &str| {
        let n = s.trim().trim_end_matches("px").parse::<f64>().ok()?;
        (n > 0. && n <= u32::MAX as f64).then(|| n.round() as u32)
    };
    let (mut width, mut height, mut view_box) = (None, None, None);
    for token in Tokenizer::from(text) {
        match token.ok()? {
            Token::ElementStart { local, .. } if local.as_str() != "svg" => return None,
            Token::Attribute { local, value, .. } => match local.as_str() {
                "width" => width = length(value.as_str()),
                "height" => height = length(value.as_str()),
                "viewBox" => {
                    let mut parts = value
                        .as_str()
                        .split(|c: char| c.is_ascii_whitespace() || c == ',')
                        .filter(|s| !s.is_empty())
                        .skip(2);
                    view_box = parts
                        .next()
                        .and_then(length)
                        .zip(parts.next().and_then(length));
                }
                _ => (),
            },
            Token::ElementEnd { .. } => return width.zip(height).or(view_box),
            _ => (),
        }
    }
    None
}

fn header(input: impl Read, mime: &str, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut input = input.take(limit);
    if mime == "image/jpeg" {
        input.by_ref().take(4096).read_to_end(&mut bytes)?;
        if bytes.len() < 4096 || imagesize::blob_size(&bytes).is_ok() {
            return Ok(bytes);
        }
    }
    input.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn dimensions(bytes: &[u8], mime: &str) -> Option<(u32, u32)> {
    if mime == "image/svg+xml" {
        return svg_dimensions(bytes);
    }
    let size = imagesize::blob_size(bytes).ok()?;
    let (w, h) = (size.width as u32, size.height as u32);
    if mime == "image/jpeg"
        && let Ok(meta) = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(bytes))
        && let Some(field) = meta.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        && matches!(field.value.get_uint(0), Some(5..=8))
    {
        return Some((h, w));
    }
    Some((w, h))
}

pub(crate) fn add_dimensions(item: &mut Value) {
    prepare_image(item, &mut 0);
}

pub(crate) fn prepare_image(item: &mut Value, inline: &mut usize) {
    use std::os::unix::fs::OpenOptionsExt;
    let path = item["path"].as_str().map(Path::new);
    let kind = match item["mime"].as_str() {
        Some("" | "application/octet-stream") | None => path.map(mime).unwrap_or_default(),
        Some(mime) => mime.split(';').next().unwrap().trim(),
    };
    let limit = match kind {
        "image/png" | "image/gif" | "image/webp" => 32,
        "image/jpeg" => 128 * 1024,
        "image/svg+xml" => 16 * 1024,
        _ => return,
    };
    let measured = ["width", "height"]
        .iter()
        .all(|&key| matches!(item[key].as_u64(), Some(1..=0xffff_ffff)));
    let can_inline = kind == "image/svg+xml" && *inline > 0 && !item["data"].is_string();
    if measured && !can_inline {
        return;
    }
    let mut embed = None;
    let read = if let Some(data) = item["data"].as_str() {
        header(DecoderReader::new(data.as_bytes(), &STANDARD), kind, limit)
    } else {
        let Some(path) = path else { return };
        let snapshot = path.parent() == Some(home().join("media").as_path());
        // Imported OMP images reference content-addressed blobs, not Ply snapshots.
        let blob = path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|s| s == "blobs")
            && path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        if !snapshot && !blob {
            return;
        }
        let Ok(file) = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
            .open(path)
        else {
            return;
        };
        let Ok(meta) = file.metadata() else { return };
        if !meta.is_file() || meta.len() == 0 {
            return;
        }
        if snapshot && can_inline && meta.len() <= limit.min(*inline as u64) {
            embed = Some(meta.len() as usize);
        } else if measured {
            return;
        }
        header(file, kind, limit)
    };
    let Ok(bytes) = read else { return };
    if !measured
        && let Some((w, h)) = dimensions(&bytes, kind)
        && w > 0
        && h > 0
    {
        item["width"] = w.into();
        item["height"] = h.into();
    }
    if embed == Some(bytes.len()) {
        *inline -= bytes.len();
        item["data"] = STANDARD.encode(bytes).into();
    }
}

pub fn transfer(q: &Value) -> Result<Value> {
    let dir = home().join("media");
    fs::create_dir_all(&dir)?;
    let offset = q["offset"].as_u64().unwrap_or_default();
    if q["op"] == "upload" {
        let key = if let Some(token) = q["token"].as_str() {
            if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("invalid upload token".into());
            }
            token.to_string()
        } else {
            id()
        };
        // Keep staging paths distinct even from a completed file named *.part.
        let temp = dir.join(format!(".{key}.part"));
        if q["cancel"] == true {
            if !q["token"].is_string() {
                return Err("missing upload token".into());
            }
            fs::remove_file(temp)?;
            return Ok(json!({}));
        }
        let source = Path::new(q["name"].as_str().ok_or("expected file name")?);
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
            let mut item = json!({"path":path,"mime":mime(source),"name":source.file_name().and_then(|s|s.to_str())});
            add_dimensions(&mut item);
            return Ok(item);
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

pub(crate) fn stream(q: &Value) -> Result<Value> {
    use std::{io, os::unix::fs::OpenOptionsExt};
    let path = Path::new(q["path"].as_str().ok_or("missing media path")?);
    let open = || -> io::Result<_> {
        let file = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > q["limit"].as_u64().unwrap_or_default() {
            return Err(io::Error::other("Not a file or exceeds size limit"));
        }
        Ok((file, meta.len()))
    };
    let (mut file, size) = match open() {
        Ok(opened) => opened,
        Err(e) => return Ok(json!({"error":e.to_string()})),
    };
    let offset = q["offset"].as_u64().unwrap_or_default();
    let len = q["length"].as_u64().unwrap_or(size);
    if offset > size || len > size - offset {
        return Ok(json!({"error":"Invalid media range"}));
    }
    let mut out = io::stdout().lock();
    if q["preview"] == true
        && len == size
        && path.parent() == Some(home().join("media").as_path())
        && let Some((bytes, edge)) = preview(&file, path, size)
    {
        writeln!(
            out,
            "{}",
            json!({"ok":{"size":size,"stream":bytes.len(),"preview":true,"edge":edge}})
        )?;
        out.write_all(&bytes)?;
        if edge > 0 {
            for start in [0, size - edge] {
                file.seek(SeekFrom::Start(start))?;
                io::copy(&mut (&mut file).take(edge), &mut out)?;
            }
        }
    } else {
        file.seek(SeekFrom::Start(offset))?;
        writeln!(out, "{}", json!({"ok":{"size":size,"stream":len}}))?;
        io::copy(&mut file.take(len), &mut out)?;
    }
    Ok(Value::Null)
}

fn preview(file: &fs::File, path: &Path, size: u64) -> Option<(Vec<u8>, u64)> {
    use std::process::Command;
    if size <= 192 * 1024 {
        return None;
    }
    let (format, edge) = match mime(path) {
        "image/png" => ("png_pipe", 0),
        "image/jpeg" => ("jpeg_pipe", 0),
        "video/mp4" | "video/quicktime" => ("mov", 64 * 1024),
        _ => return None,
    };
    // Force the demuxer: a disguised playlist must never open other files or URLs.
    let output = Command::new("/usr/bin/timeout")
        .args(["-s", "KILL", "3", "/usr/bin/ffmpeg"])
        .args(["-nostdin", "-v", "quiet", "-protocol_whitelist", "file"])
        .args(["-max_alloc", "134217728", "-max_pixels", "25165824"])
        .args(["-threads", "1", "-filter_threads", "1", "-f", format])
        .args(["-i", "/dev/stdin", "-frames:v", "1", "-vf"])
        .arg("scale='min(iw,1600)':'min(ih,640)':force_original_aspect_ratio=decrease")
        .args(["-threads", "1", "-quality", "83", "-compression_level", "1"])
        .args(["-c:v", "libwebp", "-f", "image2pipe", "-"])
        .stdin(file.try_clone().ok()?)
        .output()
        .ok()?;
    (output.status.success()
        && !output.stdout.is_empty()
        && output.stdout.len() as u64 + 2 * edge < size)
        .then_some((output.stdout, edge))
}
