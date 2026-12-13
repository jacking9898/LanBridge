use crate::identity;
use serde::Serialize;
use std::{
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const PORT: u16 = 47938;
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
// Pairing advertisements retain the v2 format for already deployed clients.
// Presence never carries a port, certificate, device name or pairing secret.
const ONLINE: &[u8] = b"LANBRIDGE3\0";
const ASK: &[u8] = b"LANBRIDGE3-ASK\0";
const PLATFORM: u8 = if cfg!(windows) { 1 } else { 2 };
const INTERVAL: Duration = Duration::from_secs(2);
const EXPIRY: Duration = Duration::from_secs(7);

#[derive(Clone)]
pub struct Peer {
    pub addr: SocketAddr,
    pub root: Vec<u8>,
    pub platform: &'static str,
}
impl Peer {
    pub fn fingerprint(&self) -> String {
        identity::digest(&self.root)
    }
}
#[derive(Clone)]
pub enum Offer {
    Idle,
    Busy,
    Ready(Peer),
}
#[derive(Clone)]
pub struct Computer {
    pub ip: Ipv4Addr,
    pub platform: &'static str,
    pub offer: Offer,
    seen: Instant,
    asked: Option<Instant>,
    sent: Option<Instant>,
}
impl Computer {
    pub fn requested(&self) -> bool {
        self.asked
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
    }
    pub fn notified(&self) -> bool {
        self.sent
            .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
    }
}

fn packet(port: u16, root: &[u8]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&port.to_be_bytes());
    bytes.push(PLATFORM);
    bytes.extend_from_slice(root);
    bytes
}

fn presence(busy: bool) -> Vec<u8> {
    [ONLINE, &[PLATFORM, u8::from(busy)]].concat()
}

pub fn advertisement(room: &crate::room::Room, ip: Ipv4Addr) -> Vec<u8> {
    match &room.session {
        Some(s) if s.net.ip == ip && s.setup.is_none() && room.pin.is_some() => {
            packet(s.port, &s.root)
        }
        other => presence(other.is_some()),
    }
}

fn platform(id: u8) -> Option<&'static str> {
    match id {
        1 => Some("Windows"),
        2 => Some("Mac"),
        _ => None,
    }
}
fn decode(bytes: &[u8], ip: Ipv4Addr) -> Option<(&'static str, Offer)> {
    if let Some(body) = bytes.strip_prefix(ONLINE) {
        let [kind, state] = body else { return None };
        return Some((
            platform(*kind)?,
            match state {
                0 => Offer::Idle,
                1 => Offer::Busy,
                _ => return None,
            },
        ));
    }
    let body = bytes.strip_prefix(MAGIC)?;
    if !(260..=1536).contains(&body.len()) {
        return None;
    }
    let port = u16::from_be_bytes([body[0], body[1]]);
    if port == 0 {
        return None;
    }
    let platform = platform(body[2])?;
    Some((
        platform,
        Offer::Ready(Peer {
            addr: (ip, port).into(),
            root: body[3..].to_vec(),
            platform,
        }),
    ))
}

pub fn computer(bytes: &[u8], ip: Ipv4Addr) -> Option<Computer> {
    let (platform, offer) = decode(bytes, ip)?;
    Some(Computer {
        ip,
        platform,
        offer,
        seen: Instant::now(),
        asked: None,
        sent: None,
    })
}

fn local_peer(ip: Ipv4Addr, nets: &[Network]) -> bool {
    ip.is_private()
        && !nets.iter().any(|net| net.ip == ip)
        && nets
            .iter()
            .any(|net| net.accepts(ip) && ip != (net.ip | !net.mask) && ip != (net.ip & net.mask))
}

#[derive(Default)]
pub struct Nearby {
    pub peers: Vec<Computer>,
    pub failed: bool,
}
impl Nearby {
    fn receive(&mut self, bytes: &[u8], ip: Ipv4Addr, nets: &[Network], idle: bool) {
        if !local_peer(ip, nets) {
            return;
        }
        if bytes == ASK {
            // A reminder is never an authorization. Only flag an already visible peer.
            if idle
                && let Some(peer) = self.peers.iter_mut().find(|p| p.ip == ip)
                && peer
                    .asked
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
            {
                peer.asked = Some(Instant::now());
            }
            return;
        }
        let Some(mut incoming) = computer(bytes, ip) else {
            return;
        };
        if let Some(peer) = self.peers.iter_mut().find(|p| p.ip == ip) {
            incoming.asked = peer.asked;
            if matches!(incoming.offer, Offer::Idle) {
                incoming.sent = peer.sent;
            }
            *peer = incoming;
        } else if self.peers.len() < 32 {
            self.peers.push(incoming);
            self.peers.sort_by_key(|p| p.ip);
        }
    }
    fn expire(&mut self, nets: &[Network], idle: bool) {
        self.peers
            .retain(|p| p.seen.elapsed() < EXPIRY && local_peer(p.ip, nets));
        if !idle {
            for peer in &mut self.peers {
                peer.asked = None;
            }
        }
    }

    pub fn notify(&mut self, ip: Ipv4Addr) -> std::io::Result<()> {
        let peer = self
            .peers
            .iter_mut()
            .find(|p| p.ip == ip && matches!(p.offer, Offer::Idle) && !p.notified())
            .ok_or(std::io::ErrorKind::NotConnected)?;
        let local = networks(false)
            .into_iter()
            .find(|n| n.accepts(ip))
            .ok_or(std::io::ErrorKind::AddrNotAvailable)?;
        let udp = UdpSocket::bind((local.ip, 0))?;
        udp.send_to(ASK, (ip, PORT))?;
        peer.sent = Some(Instant::now());
        Ok(())
    }
}

fn send_advertisement(
    local: Ipv4Addr,
    destination: SocketAddr,
    bytes: &[u8],
) -> std::io::Result<()> {
    let udp = UdpSocket::bind((local, 0))?;
    udp.set_broadcast(true)?;
    udp.send_to(bytes, destination)?;
    Ok(())
}

pub async fn discover(
    room: Arc<Mutex<crate::room::Room>>,
    exit: tokio_util::sync::CancellationToken,
    view: Arc<Mutex<Nearby>>,
) {
    if exit.is_cancelled() {
        return;
    }
    let Ok(sock) = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT)).await else {
        view.lock().unwrap().failed = true;
        return;
    };
    let mut nets = vec![];
    let mut tick = tokio::time::interval(INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buffer = [0; 1600];
    loop {
        let received = tokio::select! {
            biased;
            _=exit.cancelled()=>return,
            _=tick.tick()=>None,
            result=sock.recv_from(&mut buffer)=>Some(result),
        };
        if exit.is_cancelled() {
            return;
        }
        if received.is_none() {
            nets = networks(false);
            let mut attempted = false;
            let mut sent = false;
            for net in &nets {
                if net.mask.to_bits().count_ones() >= 31 {
                    continue;
                }
                let bytes = advertisement(&room.lock().unwrap(), net.ip);
                if exit.is_cancelled() {
                    return;
                }
                attempted = true;
                sent |=
                    send_advertisement(net.ip, (net.ip | !net.mask, PORT).into(), &bytes).is_ok();
            }
            view.lock().unwrap().failed = attempted && !sent;
        }
        let idle = room.lock().unwrap().session.is_none();
        let mut nearby = view.lock().unwrap();
        if exit.is_cancelled() {
            return;
        }
        nearby.expire(&nets, idle);
        if let Some(Ok((size, SocketAddr::V4(from)))) = received {
            nearby.receive(&buffer[..size], *from.ip(), &nets, idle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn udp_announcements_expose_only_the_active_offer() -> std::io::Result<()> {
        let local = Ipv4Addr::LOCALHOST;
        let receiver = UdpSocket::bind((local, 0))?;
        receiver.set_read_timeout(Some(Duration::from_secs(2)))?;
        let receive = |r: &crate::room::Room| -> std::io::Result<Offer> {
            send_advertisement(local, receiver.local_addr()?, &advertisement(r, local))?;
            let mut bytes = [0; 1600];
            let (size, source) = receiver.recv_from(&mut bytes)?;
            assert_eq!(source.ip(), local);
            Ok(decode(&bytes[..size], local).unwrap().1)
        };
        let mut r = crate::room::Room::new(true);
        assert!(matches!(receive(&r)?, Offer::Idle));
        r.session = Some(crate::room::Session {
            net: networks(true).remove(0),
            address: String::new(),
            port: 4567,
            root: vec![3; 512],
            fingerprint: String::new(),
            setup: None,
            cancel: tokio_util::sync::CancellationToken::new(),
        });
        r.open();
        assert!(
            matches!(receive(&r)?,Offer::Ready(p) if p.addr.port()==4567 && p.root==vec![3;512])
        );
        assert_eq!(
            advertisement(&r, Ipv4Addr::new(10, 1, 2, 3)),
            presence(true)
        );
        r.pin = None;
        assert!(matches!(receive(&r)?, Offer::Busy));
        r.session = None;
        assert!(matches!(receive(&r)?, Offer::Idle));
        Ok(())
    }
    #[test]
    fn discovery_tracks_idle_pairing_pause_and_expiry() {
        let nets = [Network {
            name: "test".into(),
            ip: Ipv4Addr::new(192, 168, 2, 3),
            mask: Ipv4Addr::new(255, 255, 255, 0),
        }];
        let other = Ipv4Addr::new(192, 168, 2, 4);
        let mut list = Nearby::default();
        let online = advertisement(&crate::room::Room::new(true), nets[0].ip);
        assert_eq!(online.len(), ONLINE.len() + 2);
        for ip in [
            nets[0].ip,
            Ipv4Addr::new(192, 168, 1, 2),
            Ipv4Addr::new(192, 168, 2, 255),
        ] {
            list.receive(&online, ip, &nets, true);
        }
        for bad in [
            ASK,
            ONLINE,
            MAGIC,
            &packet(0, &[1; 500]),
            &packet(42, &[2; 8]),
        ] {
            list.receive(bad, other, &nets, true);
        }
        assert!(list.peers.is_empty());
        list.receive(&online, other, &nets, true);
        list.receive(ASK, other, &nets, true);
        assert!(list.peers[0].requested());
        assert!(matches!(list.peers[0].offer, Offer::Idle));
        list.expire(&nets, false);
        list.receive(ASK, other, &nets, false);
        assert!(!list.peers[0].requested());
        list.receive(&packet(12345, &[1; 1024]), other, &nets, false);
        assert_eq!(list.peers.len(), 1);
        assert!(matches!(&list.peers[0].offer,Offer::Ready(p) if p.addr.port()==12345));
        list.receive(&presence(true), other, &nets, true);
        assert!(matches!(list.peers[0].offer, Offer::Busy));
        list.peers[0].seen -= EXPIRY;
        list.expire(&nets, true);
        assert!(list.peers.is_empty());
    }
}
