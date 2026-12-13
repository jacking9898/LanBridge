use crate::identity;
use serde::Serialize;
use std::{
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PORT: u16 = 47938;
const MAGIC: &[u8] = b"LANBRIDGE2\0";
#[derive(Clone, Serialize)]
pub struct Network {
    pub name: String,
    pub ip: Ipv4Addr,
    #[serde(skip)]
    pub mask: Ipv4Addr,
}
impl Network {
    pub fn accepts(&self, other: Ipv4Addr) -> bool {
        (other.is_private() || (self.ip.is_loopback() && other.is_loopback()))
            && !self.mask.is_unspecified()
            && other & self.mask == self.ip & self.mask
    }
}
pub fn networks(test: bool) -> Vec<Network> {
    if test {
        // Windows identity regression tests use a second IP after restart.
        let count = if cfg!(windows) { 2 } else { 1 };
        return (1..=count)
            .map(|suffix| Network {
                name: format!("本机测试 {suffix}"),
                ip: Ipv4Addr::new(127, 0, 0, suffix),
                mask: Ipv4Addr::new(255, 0, 0, 0),
            })
            .collect();
    }
    let mut result = vec![];
    for nic in if_addrs::get_if_addrs().unwrap_or_default() {
        if let if_addrs::IfAddr::V4(a) = nic.addr
            && a.ip.is_private()
            && !a.netmask.is_unspecified()
        {
            #[cfg(target_os = "macos")]
            if !nic.name.starts_with("en") {
                continue;
            }
            result.push(Network {
                name: nic.name,
                ip: a.ip,
                mask: a.netmask,
            })
        }
    }
    result
}
#[derive(Clone)]
pub struct Peer {
    pub addr: SocketAddr,
    pub root: Vec<u8>,
    pub platform: &'static str,
    pub(crate) seen: Instant,
}
impl Peer {
    pub fn fingerprint(&self) -> String {
        identity::digest(&self.root)
    }
}
fn packet(port: u16, root: &[u8]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&port.to_be_bytes());
    bytes.push(if cfg!(windows) { 1 } else { 2 });
    bytes.extend_from_slice(root);
    bytes
}
fn decode(bytes: &[u8], sender: SocketAddr, nets: &[Network]) -> Option<Peer> {
    let SocketAddr::V4(from) = sender else {
        return None;
    };
    if !nets.iter().any(|n| n.accepts(*from.ip())) || nets.iter().any(|n| n.ip == *from.ip()) {
        return None;
    }
    let body = bytes.strip_prefix(MAGIC)?;
    if !(260..=1536).contains(&body.len()) {
        return None;
    }
    let port = u16::from_be_bytes([body[0], body[1]]);
    if port == 0 {
        return None;
    }
    let platform = match body[2] {
        1 => "Windows",
        2 => "Mac",
        _ => return None,
    };
    Some(Peer {
        addr: SocketAddr::from((*from.ip(), port)),
        root: body[3..].to_owned(),
        platform,
        seen: Instant::now(),
    })
}
pub fn announce(net: &Network, port: u16, root: &[u8]) -> std::io::Result<()> {
    if net.ip.is_loopback() {
        return Ok(());
    }
    let udp = UdpSocket::bind((net.ip, 0))?;
    udp.set_broadcast(true)?;
    udp.send_to(&packet(port, root), (net.ip | !net.mask, PORT))?;
    Ok(())
}
#[derive(Default)]
pub struct Nearby {
    pub peers: Vec<Peer>,
    pub failed: bool,
}
pub fn discover() -> Arc<Mutex<Nearby>> {
    let state = Arc::new(Mutex::new(Nearby::default()));
    let output = Arc::downgrade(&state);
    std::thread::spawn(move || {
        let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT)) else {
            if let Some(view) = output.upgrade() {
                view.lock().unwrap().failed = true
            }
            return;
        };
        let _ = sock.set_read_timeout(Some(Duration::from_secs(1)));
        let mut buffer = [0; 1600];
        let mut nets = networks(false);
        let mut refresh = Instant::now();
        while let Some(view) = output.upgrade() {
            let packet = sock.recv_from(&mut buffer).ok();
            if refresh.elapsed().as_secs() > 5 {
                nets = networks(false);
                refresh = Instant::now()
            }
            let mut found = view.lock().unwrap();
            found.peers.retain(|p| p.seen.elapsed().as_secs() < 6);
            if let Some((count, from)) = packet
                && let Some(peer) = decode(&buffer[..count], from, &nets)
            {
                found.peers.retain(|p| p.addr != peer.addr);
                if found.peers.len() < 32 {
                    found.peers.push(peer);
                    found.peers.sort_by_key(|p| p.addr)
                }
            }
        }
    });
    state
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discover_only_local_hosts() {
        let n = Network {
            name: "LAN".into(),
            ip: Ipv4Addr::new(192, 168, 2, 3),
            mask: Ipv4Addr::new(255, 255, 255, 0),
        };
        let bytes = packet(12345, &[1; 1024]);
        let read = |addr: &str| decode(&bytes, addr.parse().unwrap(), std::slice::from_ref(&n));
        assert!(read("192.168.1.2:4300").is_none());
        assert!(read("192.168.2.3:4300").is_none());
        assert_eq!(
            read("192.168.2.2:4300").unwrap().addr.to_string(),
            "192.168.2.2:12345"
        );
    }
}
