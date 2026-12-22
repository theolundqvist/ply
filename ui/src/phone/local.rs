use super::ssh;
use std::{
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
};

pub(crate) struct Offer {
    socket: UdpSocket,
    id: String,
}

pub(crate) struct Receipt {
    offer: Offer,
    peer: SocketAddr,
}

impl Offer {
    pub(super) fn open() -> io::Result<Self> {
        let route = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        route.connect("192.0.2.1:9")?;
        let SocketAddr::V4(addr) = route.local_addr()? else {
            unreachable!()
        };
        if !addr.ip().is_private() {
            return Err(io::Error::other("No private IPv4 route"));
        }
        Self::bind(*addr.ip())
    }

    fn bind(ip: Ipv4Addr) -> io::Result<Self> {
        let socket = UdpSocket::bind((ip, 0))?;
        socket.set_nonblocking(true)?;
        let mut bytes = [0; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(Self {
            socket,
            id: format!("{:032x}", u128::from_be_bytes(bytes)),
        })
    }

    pub(super) fn endpoint(&self) -> io::Result<serde_json::Value> {
        let addr = self.socket.local_addr()?;
        Ok(serde_json::json!({"host":addr.ip(),"port":addr.port(),"id":self.id}))
    }

    pub(super) fn receive(&self) -> Option<(String, SocketAddr)> {
        let mut buf = [0; 160];
        let (n, peer) = self.socket.recv_from(&mut buf).ok()?;
        let key = std::str::from_utf8(&buf[..n])
            .ok()?
            .strip_prefix("ply-phone:")?
            .strip_prefix(&self.id)?
            .strip_prefix(':')?;
        ssh::ed25519(key).then(|| (key.to_owned(), peer))
    }

    pub(super) fn receipt(self, peer: SocketAddr) -> Receipt {
        Receipt { offer: self, peer }
    }
}

impl Receipt {
    pub(super) fn approved(&self) {
        let message = format!("ply-approved:{}", self.offer.id);
        let _ = self.offer.socket.send_to(message.as_bytes(), self.peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    #[test]
    fn only_the_current_scan_gets_an_approval_receipt() {
        let offer = Offer::bind(Ipv4Addr::LOCALHOST).unwrap();
        let phone = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        phone.connect(offer.socket.local_addr().unwrap()).unwrap();
        phone
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let mut blob = b"\0\0\0\x0bssh-ed25519\0\0\0\x20".to_vec();
        blob.extend([1; 32]);
        let key = format!("ssh-ed25519 {}", STANDARD.encode(blob));
        let id = offer.id.clone();
        for packet in [
            format!("ply-phone:stale:{key}"),
            format!("ply-phone:{id}:{key}\nextra"),
        ] {
            phone.send(packet.as_bytes()).unwrap();
            assert!(offer.receive().is_none());
        }
        phone
            .send(format!("ply-phone:{id}:{key}").as_bytes())
            .unwrap();
        let (actual, peer) = offer.receive().unwrap();
        assert_eq!(actual, key);
        offer.receipt(peer).approved();
        let mut buf = [0; 64];
        let n = phone.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], format!("ply-approved:{id}").as_bytes());
    }
}
