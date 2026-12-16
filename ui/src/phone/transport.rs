use super::{Stage, qr_image, ssh};
use crate::remote;
use async_channel::Sender;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, UdpSocket},
    sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

const LIFETIME: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(80);

fn route_address() -> Option<Ipv4Addr> {
    // UDP connect selects a source address without sending a packet.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn lan_address() -> Option<Ipv4Addr> {
    let route = route_address();
    let output = std::process::Command::new("/sbin/ifconfig")
        .arg("-a")
        .output()
        .ok()?;
    let mut ethernet = false;
    let mut first = None;
    for line in std::str::from_utf8(&output.stdout).ok()?.lines() {
        if !line.starts_with(char::is_whitespace) {
            ethernet = line.starts_with("en") && line.contains("<UP,");
        } else if ethernet
            && let Some(ip) = line
                .trim_start()
                .strip_prefix("inet ")
                .and_then(|s| s.split_whitespace().next()?.parse::<Ipv4Addr>().ok())
            && ip.is_private()
        {
            if Some(ip) == route {
                return Some(ip);
            }
            first.get_or_insert(ip);
        }
    }
    first
}

#[cfg(not(target_os = "macos"))]
fn lan_address() -> Option<Ipv4Addr> {
    route_address()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    nonce: String,
    key: String,
}

fn cancelled(approval: &Receiver<()>) -> bool {
    matches!(approval.try_recv(), Err(TryRecvError::Disconnected))
}

fn read_key(
    stream: &mut TcpStream,
    nonce: &str,
    expires: Instant,
    approval: &Receiver<()>,
) -> Option<String> {
    let until = expires.min(Instant::now() + Duration::from_secs(3));
    let mut buf = [0; 512];
    let mut used = 0;
    while used < buf.len() && Instant::now() < until && !cancelled(approval) {
        match stream.read(&mut buf[used..]) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = &buf[used..used + n];
                used += n;
                if chunk.contains(&b'\n') {
                    let line = buf[..used].strip_suffix(b"\n")?;
                    if !line.trim_ascii_start().starts_with(b"{") || line.contains(&b'\n') {
                        return None;
                    }
                    let request: Request = serde_json::from_slice(line).ok()?;
                    return (request.nonce == nonce && ssh::ed25519(&request.key))
                        .then_some(request.key);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let _ = approval.recv_timeout(POLL);
            }
            Err(_) => break,
        }
    }
    None
}

fn reply(stream: &mut TcpStream, approved: bool) -> io::Result<()> {
    stream.write_all(if approved {
        b"{\"approved\":true}\n"
    } else {
        b"{\"approved\":false}\n"
    })
}

fn expired() -> io::Error {
    io::Error::other("Pairing expired. Start again to get a new QR code.")
}

fn accept(
    listener: TcpListener,
    nonce: &str,
    expires: Instant,
    approval: &Receiver<()>,
) -> io::Result<(TcpStream, String)> {
    while Instant::now() < expires && !cancelled(approval) {
        match listener.accept() {
            Ok((mut stream, peer)) => {
                stream.set_nonblocking(true)?;
                if matches!(peer.ip(), IpAddr::V4(ip) if ip.is_private())
                    && let Some(key) = read_key(&mut stream, nonce, expires, approval)
                {
                    return Ok((stream, key));
                }
                let _ = reply(&mut stream, false);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let _ = approval.recv_timeout(POLL);
            }
            Err(e) => return Err(e),
        }
    }
    Err(expired())
}

fn confirm(stream: &TcpStream, expires: Instant, approval: &Receiver<()>) -> io::Result<()> {
    while Instant::now() < expires {
        let approved = match approval.recv_timeout(POLL) {
            Ok(()) => true,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("Pairing cancelled."));
            }
            Err(RecvTimeoutError::Timeout) => false,
        };
        if !matches!(stream.peek(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
            return Err(io::Error::other(
                "The phone disconnected or sent unexpected data. Pair again.",
            ));
        }
        if approved && Instant::now() < expires {
            return Ok(());
        }
    }
    Err(expired())
}

pub(super) fn pair(events: &Sender<Stage>, approval: Receiver<()>) -> io::Result<()> {
    let server = ssh::Server::current()?;
    let address = lan_address().ok_or_else(|| {
        io::Error::other(
            "Join the same private Wi-Fi or Ethernet network as your phone, then try again.",
        )
    })?;
    let nonce = remote::key()?;
    if cancelled(&approval) {
        return Err(io::Error::other("Pairing cancelled."));
    }
    let listener = TcpListener::bind((address, 0))?;
    listener.set_nonblocking(true)?;
    let image = qr_image(&serde_json::to_vec(&json!({
        "v": 1,
        "server": server,
        "address": address,
        "port": listener.local_addr()?.port(),
        "nonce": nonce,
    }))?)?;
    let expires = Instant::now() + LIFETIME;
    let target: gpui::SharedString = server.destination().into();
    let _ = events.send_blocking(Stage::Scan(image, target.clone()));
    let (mut stream, key) = accept(listener, &nonce, expires, &approval)?;
    let digest = Sha256::digest(key.as_bytes());
    let code = u32::from_be_bytes(digest[..4].try_into().unwrap());
    let _ = events.send_blocking(Stage::Confirm(code, target));
    let result = confirm(&stream, expires, &approval).and_then(|()| server.authorize(&key));
    let sent = reply(&mut stream, result.is_ok());
    result?;
    sent.map_err(|_| {
        io::Error::other(
            "Phone authorized, but the reply could not be delivered. Pair again to finish.",
        )
    })
}
