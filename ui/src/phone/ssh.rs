use crate::remote;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::{self, Write},
    process::{Command, Stdio},
};

#[derive(serde::Serialize)]
pub(crate) struct Server {
    #[serde(skip)]
    alias: String,
    host: String,
    user: String,
    port: u16,
    #[serde(rename = "hostKey")]
    host_key: String,
}

pub(super) fn ed25519(key: &str) -> bool {
    let Some(encoded) = key.strip_prefix("ssh-ed25519 ") else {
        return false;
    };
    let mut blob = [0; 51];
    encoded.len() == 68
        && STANDARD.decode_slice(encoded, &mut blob).ok() == Some(blob.len())
        && blob.starts_with(b"\0\0\0\x0bssh-ed25519\0\0\0\x20")
        && blob[19..].iter().any(|&b| b != 0)
}

fn ssh() -> Command {
    let mut cmd = Command::new("/usr/bin/ssh");
    cmd.args([
        "-T",
        "-S",
        "none",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oUpdateHostKeys=no",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oForwardX11=no",
        "-oConnectTimeout=6",
        "-oServerAliveInterval=5",
        "-oServerAliveCountMax=2",
    ]);
    cmd
}

impl Server {
    pub(super) fn current() -> io::Result<Self> {
        let alias = remote::host()?.ok_or_else(|| {
            io::Error::other("Set PLY_HOST to a trusted SSH alias to pair a phone. Local mode has no SSH target.")
        })?;
        let config = ssh().arg("-G").arg(&alias).output()?;
        let invalid =
            || io::Error::other("Check the hostname, username and port in your SSH configuration.");
        if !config.status.success() {
            return Err(invalid());
        }
        let config = std::str::from_utf8(&config.stdout).map_err(|_| invalid())?;
        let field = |name| {
            config
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(' ')?;
                    (key == name
                        && !value.is_empty()
                        && value.len() <= 255
                        && value.bytes().all(|b| b.is_ascii_graphic()))
                    .then_some(value)
                })
                .ok_or_else(invalid)
        };
        let host = field("hostname")?.to_owned();
        let user = field("user")?.to_owned();
        let port = field("port")?
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(invalid)?;
        let public = ssh()
            .arg(&alias)
            .arg("cat /etc/ssh/ssh_host_ed25519_key.pub")
            .output()?;
        if !public.status.success() {
            return Err(io::Error::other(
                "Cannot read the server’s public host key. Check your trusted SSH connection and Twingate.",
            ));
        }
        let invalid_key =
            || io::Error::other("The server did not return a valid Ed25519 public host key.");
        let line = public.stdout.split(|&b| b == b'\n').next().unwrap();
        let mut words = line
            .split(|b| b.is_ascii_whitespace())
            .filter(|w| !w.is_empty());
        let (Some(b"ssh-ed25519"), Some(blob)) = (words.next(), words.next()) else {
            return Err(invalid_key());
        };
        let host_key = format!(
            "ssh-ed25519 {}",
            std::str::from_utf8(blob).map_err(|_| invalid_key())?
        );
        if !ed25519(&host_key) {
            return Err(invalid_key());
        }
        Ok(Self {
            alias,
            host,
            user,
            port,
            host_key,
        })
    }

    pub(super) fn destination(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }

    pub(super) fn authorize(&self, key: &str) -> io::Result<()> {
        let mut child = ssh()
            .arg(&self.alias)
            .arg(INSTALL)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let sent = writeln!(
            child.stdin.take().unwrap(),
            "{}\n{}\nrestrict,command=\"~/.local/bin/ply bridge\" {key} ply-ios",
            self.user,
            self.host_key
        );
        let status = child.wait()?;
        sent?;
        if !status.success() {
            return Err(io::Error::other(
                "Could not authorize this phone. Check the SSH target, Python 3 and permissions on ~/.ssh/authorized_keys.",
            ));
        }
        Ok(())
    }
}

const INSTALL: &str = r#"python3 -c '
import fcntl, os, pwd, sys
user, host, entry = sys.stdin.buffer.read().splitlines(keepends=True)
if not entry.endswith(b"\n") or user.rstrip() != os.fsencode(pwd.getpwuid(os.getuid()).pw_name):
    sys.exit(1)
with open("/etc/ssh/ssh_host_ed25519_key.pub", "rb") as f:
    if f.readline().split()[:2] != host.split():
        sys.exit(1)
folder = os.path.expanduser("~/.ssh")
os.makedirs(folder, mode=0o700, exist_ok=True)
fd = os.open(folder + "/authorized_keys", os.O_RDWR | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o600)
with os.fdopen(fd, "a+b") as keys:
    fcntl.flock(keys, fcntl.LOCK_EX)
    keys.seek(0)
    last = b""
    for last in keys:
        if last.rstrip(b"\r\n") == entry[:-1]:
            sys.exit(0)
    keys.write((b"\n" if last and not last.endswith(b"\n") else b"") + entry)
'"#;
