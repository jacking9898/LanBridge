//! Directed discovery for individual, remembered computers. No range scans.
//! The fixed endpoint has no HTTP routes. It returns only the same public
//! offer as UDP discovery; all pairing and transfers still use pinned HTTPS.
use crate::{
    lan::{self, Computer, Network, PORT},
    room::Room,
    vault,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

const HELLO: &[u8; 12] = b"LANBRIDGE4?\n";
const MAX: usize = 16;
const WAIT: Duration = Duration::from_secs(2);
const PERIOD: Duration = Duration::from_secs(5);
pub type Shared = Arc<Mutex<Book>>;

#[derive(Clone, Default)]
pub struct Entry {
    pub computer: Option<Computer>,
    pub checked: bool,
    pub checking: bool,
}
#[derive(Default)]
pub struct Book {
    file: Option<PathBuf>,
    paused: bool,
    cycle: CancellationToken,
    pub entries: BTreeMap<Ipv4Addr, Entry>,
    pub unavailable: bool,
    pub error: bool,
}

fn valid(ip: Ipv4Addr) -> bool {
    ip.is_private() && !matches!(ip.octets()[3], 0 | 255)
}

pub fn parse(input: &str) -> Result<(Ipv4Addr, Option<SocketAddrV4>)> {
    let raw = input.trim().trim_end_matches('/');
    let (ip, address) = if let Ok(ip) = raw.parse::<Ipv4Addr>() {
        (ip, None)
    } else {
        let addr: SocketAddrV4 = raw
            .strip_prefix("https://")
            .unwrap_or(raw)
            .parse()
            .context("输入内网 IPv4 或完整 HTTPS 地址，不含配对码")?;
        ensure!(addr.port() != 0, "端口无效");
        (*addr.ip(), Some(addr))
    };
    ensure!(valid(ip), "请使用另一台电脑的内网 IPv4 地址");
    Ok((ip, address))
}

impl Book {
    fn load(file: PathBuf) -> Result<Self> {
        let mut book = Self {
            file: Some(file.clone()),
            ..Default::default()
        };
        let settings = file.with_file_name("automatic-discovery.json");
        if settings.try_exists()? {
            ensure!(fs::metadata(&settings)?.len() <= 16, "自动发现设置无效");
            book.paused = !serde_json::from_slice::<bool>(&fs::read(settings)?)?;
        }
        if file.try_exists()? {
            ensure!(fs::metadata(&file)?.len() <= 4096, "地址列表过大");
            let ips: Vec<Ipv4Addr> = serde_json::from_slice(&fs::read(file)?)?;
            ensure!(
                ips.len() <= MAX && ips.iter().all(|ip| valid(*ip)),
                "地址列表无效"
            );
            for ip in ips {
                book.entries.insert(ip, Entry::default());
            }
        }
        Ok(book)
    }
    pub fn enabled(&self) -> bool {
        !self.paused
    }
    pub fn set_enabled(&mut self, enabled: bool) -> Result<()> {
        if self.enabled() == enabled {
            return Ok(());
        }
        if let Some(file) = &self.file {
            Self::write(&file.with_file_name("automatic-discovery.json"), &enabled)?;
        } else if self.error {
            anyhow::bail!("无法保存自动发现设置");
        }
        self.paused = !enabled;
        self.cycle.cancel();
        self.cycle = CancellationToken::new();
        self.unavailable = false;
        for entry in self.entries.values_mut() {
            *entry = Entry::default();
        }
        Ok(())
    }
    fn persist(&self) -> Result<()> {
        let file = self.file.as_ref().context("无法读取已记住的电脑")?;
        Self::write(file, &self.entries.keys().collect::<Vec<_>>())
    }
    pub(crate) fn write(file: &std::path::Path, data: &impl serde::Serialize) -> Result<()> {
        let dir = file.parent().context("没有设置目录")?;
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut temp, data)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(file)?;
        Ok(())
    }
    pub fn remember(&mut self, ip: Ipv4Addr) -> Result<()> {
        ensure!(valid(ip), "仅支持内网 IPv4");
        if self.entries.contains_key(&ip) {
            return Ok(());
        }
        ensure!(self.entries.len() < MAX, "已记住 16 台电脑，请先移除旧地址");
        self.entries.insert(ip, Entry::default());
        if let Err(e) = self.persist() {
            self.entries.remove(&ip);
            return Err(e);
        }
        Ok(())
    }
    pub fn forget(&mut self, ip: Ipv4Addr) -> Result<()> {
        if let Some(old) = self.entries.remove(&ip)
            && let Err(e) = self.persist()
        {
            self.entries.insert(ip, old);
            return Err(e);
        }
        Ok(())
    }
}

async fn lookup(addr: SocketAddrV4) -> Result<Computer> {
    timeout(WAIT, async {
        let mut socket = TcpStream::connect(addr).await?;
        socket.write_all(HELLO).await?;
        let len = socket.read_u16().await? as usize;
        ensure!((1..=1600).contains(&len), "发现响应长度异常");
        let mut data = vec![0; len];
        socket.read_exact(&mut data).await?;
        lan::computer(&data, *addr.ip()).context("对方未返回有效的近传状态")
    })
    .await?
}

async fn reply(mut stream: TcpStream, local: Ipv4Addr, room: Arc<Mutex<Room>>) -> Result<()> {
    let mut hello = [0; HELLO.len()];
    stream.read_exact(&mut hello).await?;
    ensure!(&hello == HELLO, "未知请求");
    let bytes = lan::advertisement(&room.lock().unwrap(), local);
    stream.write_u16(bytes.len().try_into()?).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

async fn serve(
    listener: TcpListener,
    network: Network,
    room: Arc<Mutex<Room>>,
    cancel: CancellationToken,
) {
    let limit = Arc::new(Semaphore::new(8));
    loop {
        let accepted = tokio::select! {
            biased;
            _=cancel.cancelled()=>return,
            result=listener.accept()=>result,
        };
        let Ok((stream, std::net::SocketAddr::V4(from))) = accepted else {
            sleep(Duration::from_millis(250)).await;
            continue;
        };
        if !network.accepts(*from.ip()) || *from.ip() == network.ip {
            continue;
        }
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let room = room.clone();
        let ip = network.ip;
        let stop = cancel.clone();
        tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                biased;
                _=stop.cancelled()=>(),
                _=timeout(WAIT,reply(stream,ip,room))=>(),
            }
        });
    }
}

// An incoming client may be behind NAT. Never store a self-reported address,
// or automatically remember a gateway that does not itself run LanBridge.
pub fn remember_incoming(book: Shared, ip: Ipv4Addr) {
    let stop = {
        let b = book.lock().unwrap();
        if b.paused || !valid(ip) || b.entries.contains_key(&ip) {
            return;
        }
        b.cycle.clone()
    };
    tokio::spawn(async move {
        if matches!(
            stop.run_until_cancelled(lookup(SocketAddrV4::new(ip, PORT)))
                .await,
            Some(Ok(_))
        ) {
            let mut book = book.lock().unwrap();
            if stop.is_cancelled() {
                return;
            }
            if book.remember(ip).is_err() {
                book.error = true;
            }
        }
    });
}

// An explicit lookup while paused never starts the periodic worker.
pub fn query_once(book: Shared, ip: Ipv4Addr, runtime: &tokio::runtime::Handle) {
    let stop = {
        let mut b = book.lock().unwrap();
        if !b.paused {
            return;
        }
        let Some(entry) = b.entries.get_mut(&ip) else {
            return;
        };
        if entry.checking {
            return;
        }
        *entry = Entry {
            checking: true,
            ..Default::default()
        };
        b.cycle.clone()
    };
    runtime.spawn(async move {
        let local = lan::networks(false).iter().any(|n| n.ip == ip);
        let computer = if local {
            None
        } else {
            stop.run_until_cancelled(lookup(SocketAddrV4::new(ip, PORT)))
                .await
                .and_then(Result::ok)
        };
        let mut b = book.lock().unwrap();
        if !stop.is_cancelled()
            && let Some(entry) = b.entries.get_mut(&ip)
            && entry.checking
        {
            *entry = Entry {
                computer,
                checked: true,
                checking: false,
            };
        }
    });
}
pub fn start(
    room: Arc<Mutex<Room>>,
    exit: CancellationToken,
    nearby: Arc<Mutex<lan::Nearby>>,
) -> Shared {
    let loaded = vault::directory()
        .and_then(|dir| Book::load(dir.parent().context("设置目录异常")?.join("computers.json")));
    let book = Arc::new(Mutex::new(loaded.unwrap_or_else(|_| Book {
        error: true,
        paused: true,
        ..Default::default()
    })));
    let state = book.clone();
    tokio::spawn(async move {
        loop {
            let (enabled, cycle) = {
                let b = state.lock().unwrap();
                (b.enabled(), b.cycle.clone())
            };
            if !enabled {
                tokio::select! {_=exit.cancelled()=>break,_=cycle.cancelled()=>continue}
            }
            let stop = cycle.child_token();
            tokio::select! {
                biased;
                _=exit.cancelled()=>{stop.cancel();break;},
                _=async{
                    tokio::join!(lan::discover(room.clone(),stop.clone(),nearby.clone()),directed(state.clone(),room.clone(),stop.clone()));
                }=>{}
            }
            *nearby.lock().unwrap() = lan::Nearby::default();
        }
    });
    book
}
async fn directed(state: Shared, room: Arc<Mutex<Room>>, exit: CancellationToken) {
    let mut listeners: BTreeMap<Ipv4Addr, (Ipv4Addr, CancellationToken)> = BTreeMap::new();
    loop {
        if exit.is_cancelled() {
            break;
        }
        let nets = lan::networks(false);
        listeners.retain(|ip, (mask, cancel)| {
            let keep = nets.iter().any(|net| net.ip == *ip && net.mask == *mask);
            if !keep {
                cancel.cancel();
            }
            keep
        });
        let mut unavailable = false;
        for net in &nets {
            if listeners.contains_key(&net.ip) || net.mask.to_bits().count_ones() >= 31 {
                continue;
            }
            match TcpListener::bind((net.ip, PORT)).await {
                Ok(listener) => {
                    let cancel = exit.child_token();
                    listeners.insert(net.ip, (net.mask, cancel.clone()));
                    tokio::spawn(serve(listener, net.clone(), room.clone(), cancel));
                }
                Err(_) => unavailable = true,
            }
        }
        let targets = {
            let mut b = state.lock().unwrap();
            if exit.is_cancelled() {
                return;
            }
            b.unavailable = unavailable;
            b.entries.keys().copied().collect::<Vec<_>>()
        };
        for ip in targets {
            let state = state.clone();
            let local = nets.iter().any(|n| n.ip == ip);
            let stop = exit.clone();
            tokio::spawn(async move {
                let computer = if local {
                    None
                } else {
                    tokio::select! {biased; _=stop.cancelled()=>return, result=lookup(SocketAddrV4::new(ip,PORT))=>result.ok()}
                };
                let mut b = state.lock().unwrap();
                if !stop.is_cancelled()
                    && let Some(entry) = b.entries.get_mut(&ip)
                {
                    entry.computer = computer;
                    entry.checked = true;
                }
            });
        }
        tokio::select! {_=exit.cancelled()=>break,_=sleep(PERIOD)=>{}}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::Offer;

    #[test]
    fn toggle_cancels_discovery_but_keeps_saved_addresses() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("computers.json");
        let mut book = Book::load(file.clone())?;
        assert!(book.enabled());
        let ip = Ipv4Addr::new(10, 2, 3, 4);
        book.remember(ip)?;
        let previous = book.cycle.child_token();
        book.entries.get_mut(&ip).unwrap().checked = true;
        book.set_enabled(false)?;
        assert!(previous.is_cancelled());
        assert!(!book.entries[&ip].checked);
        let mut restored = Book::load(file.clone())?;
        assert!(!restored.enabled());
        assert!(restored.entries.contains_key(&ip));
        let paused = restored.cycle.clone();
        restored.set_enabled(true)?;
        assert!(paused.is_cancelled());
        assert!(Book::load(file)?.enabled());
        Ok(())
    }

    #[test]
    fn remember_ip_only_and_forget() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("computers.json");
        let mut book = Book::load(file.clone())?;
        for bad in [
            "127.0.0.1",
            "8.8.8.8",
            "10.0.0.255",
            "http://10.1.1.1:18",
            "10.1.1.1:0",
            "https://10.1.1.1:18/#123456",
            "https://user@10.1.1.1:18",
        ] {
            assert!(parse(bad).is_err());
        }
        let (ip, addr) = parse(" https://10.1.1.1:4567/ ")?;
        assert_eq!(addr.unwrap().port(), 4567);
        book.remember(ip)?;
        book.remember(parse("10.1.1.1")?.0)?;
        assert_eq!(fs::read_to_string(&file)?, r#"["10.1.1.1"]"#);
        let mut loaded = Book::load(file.clone())?;
        assert!(loaded.entries.contains_key(&ip));
        loaded.forget(ip)?;
        assert!(Book::load(file)?.entries.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn directed_discovery_tracks_port_changes_and_pause() -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST;
        let listener = TcpListener::bind((ip, 0)).await?;
        let addr = SocketAddrV4::new(ip, listener.local_addr()?.port());
        let room = Arc::new(Mutex::new(Room::new(true)));
        let server = room.clone();
        let task = tokio::spawn(async move {
            for _ in 0..4 {
                let (socket, _) = listener.accept().await?;
                reply(socket, ip, server.clone()).await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        assert!(matches!(lookup(addr).await?.offer, Offer::Idle));
        for port in [4567, 5678] {
            {
                let mut r = room.lock().unwrap();
                r.session = Some(crate::room::Session {
                    net: lan::networks(true).remove(0),
                    address: String::new(),
                    port,
                    root: vec![3; 512],
                    fingerprint: String::new(),
                    setup: None,
                    cancel: CancellationToken::new(),
                });
                r.open();
            }
            assert!(
                matches!(lookup(addr).await?.offer,Offer::Ready(p) if p.addr.port()==port && p.root==vec![3;512])
            );
        }
        room.lock().unwrap().pin = None;
        assert!(matches!(lookup(addr).await?.offer, Offer::Busy));
        task.await??;
        Ok(())
    }
}
