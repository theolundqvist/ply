//! Raw TCP over `ply bridge`, so a phone can open the host's localhost previews.
use crate::Result;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Write},
    net::{Ipv4Addr, Ipv6Addr, Shutdown, TcpStream},
    os::fd::AsFd,
};

pub(crate) fn port(line: &str) -> Option<u16> {
    let request: Value = serde_json::from_str(line).ok()?;
    (request["op"] == "tunnel").then(|| {
        request["port"]
            .as_u64()
            .and_then(|port| port.try_into().ok())
            .unwrap_or(0)
    })
}

pub(crate) fn run(port: u16) -> Result<()> {
    let mut out = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let connected = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .or_else(|_| TcpStream::connect((Ipv6Addr::LOCALHOST, port)));
    let mut socket = match connected {
        Ok(socket) => socket,
        Err(e) => {
            writeln!(out, "{}", json!({"error":format!("localhost:{port}: {e}")}))?;
            return Ok(());
        }
    };
    socket.set_nodelay(true)?;
    writeln!(out, "{}", json!({"ok":true}))?;
    let mut upload = socket.try_clone()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut upload);
        let _ = upload.shutdown(Shutdown::Both);
    });
    let _ = io::copy(&mut socket, &mut out);
    Ok(())
}
