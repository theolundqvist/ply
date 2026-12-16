use crate::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use curl::easy::{Easy, List};
use serde_json::{Value, json};
use std::time::Duration;

const CHUNK: usize = 384 * 1024;

pub(crate) fn chunk(q: &Value) -> Result<Value> {
    fetch(super::port()?, q)
}

fn fetch(port: u16, q: &Value) -> Result<Value> {
    let url = q["url"].as_str().ok_or("Missing media link")?;
    let variant = match q["as"].as_str() {
        None => "",
        Some("still") => "&as=still",
        Some("video") => "&as=video",
        Some(_) => return Err("Unknown media variant".into()),
    };
    let offset = q["offset"].as_u64().unwrap_or_default();
    let mut http = Easy::new();
    let target = http.url_encode(url.as_bytes());
    http.proxy("")?;
    http.url(&format!(
        "http://127.0.0.1:{port}/api/image?url={target}{variant}"
    ))?;
    // The phone bridge drops the connection after 20 s; Cockpit keeps caching the source.
    http.timeout(Duration::from_secs(15))?;
    let mut headers = List::new();
    headers.append(&format!(
        "Range: bytes={offset}-{}",
        offset.saturating_add(CHUNK as u64 - 1)
    ))?;
    http.http_headers(headers)?;
    let (mut data, mut fields) = (Vec::new(), Vec::new());
    {
        let mut transfer = http.transfer();
        transfer.header_function(|line| {
            fields.push(String::from_utf8_lossy(line).into_owned());
            true
        })?;
        transfer.write_function(|bytes| {
            if data.len() + bytes.len() > CHUNK {
                return Ok(0);
            }
            data.extend_from_slice(bytes);
            Ok(bytes.len())
        })?;
        transfer.perform()?;
    }
    if http.response_code()? != 206 {
        let reason: String = String::from_utf8_lossy(&data).chars().take(300).collect();
        return Err(format!("Cockpit media unavailable: {}", reason.trim()).into());
    }
    let header = |name: &str| {
        fields.iter().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    };
    let size = header("content-range")
        .and_then(|range| range.rsplit_once('/')?.1.parse::<u64>().ok())
        .ok_or("Invalid Cockpit media range")?;
    Ok(
        json!({"offset": offset + data.len() as u64, "size": size, "base64": STANDARD.encode(&data),
        "mime": header("content-type"), "kind": header("x-media-kind")}),
    )
}

#[test]
fn reads_one_range_of_a_cockpit_still() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
        let request: Vec<String> = lines.by_ref().take_while(|l| !l.is_empty()).collect();
        (&stream).write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Type: image/png\r\nX-Media-Kind: video\r\nContent-Range: bytes 393216-393220/393221\r\nContent-Length: 5\r\n\r\nhello").unwrap();
        request
    });
    let url = "https://github.com/user-attachments/assets/0a1b-2c&as=x";
    let reply = fetch(port, &json!({"url": url, "as": "still", "offset": 393216})).unwrap();
    let request = server.join().unwrap();
    assert_eq!(
        request[0],
        "GET /api/image?url=https%3A%2F%2Fgithub.com%2Fuser-attachments%2Fassets%2F0a1b-2c%26as%3Dx&as=still HTTP/1.1"
    );
    assert!(request.iter().any(|l| l == "Range: bytes=393216-786431"));
    assert_eq!(
        reply,
        json!({"offset": 393221, "size": 393221, "base64": "aGVsbG8=", "mime": "image/png", "kind": "video"})
    );
    assert!(fetch(port, &json!({"url": url, "as": "tile"})).is_err());
}
