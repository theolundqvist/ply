//! Raw TCP over `ply bridge`, so a phone can open the host's localhost previews.
use crate::Result;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read, Write},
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

// io::copy splices, which locks the pipe while the socket is idle and freezes sshd.
fn copy(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut buffer = vec![0; 64 << 10];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => to.write_all(&buffer[..n])?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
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
        let _ = copy(&mut io::stdin().lock(), &mut upload);
        let _ = upload.shutdown(Shutdown::Both);
    });
    let _ = copy(&mut socket, &mut out);
    Ok(())
}
