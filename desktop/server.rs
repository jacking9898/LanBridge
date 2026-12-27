use crate::{
    http, identity, lan,
    room::{Room, Session, secret},
};
use anyhow::{Context, Result, ensure};
use axum::{Extension, Router};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde_json::json;
use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

// The loopback compatibility harness shares one on-disk test identity.
#[cfg(test)]
pub static LOOPBACK_TEST: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub struct Server {
    pub room: Arc<Mutex<Room>>,
    pub desktop: Arc<std::sync::OnceLock<eframe::egui::Context>>,
    pub known: crate::known::Shared,
    pub runtime: tokio::runtime::Handle,
    pub host_name: Option<String>,
    pub nearby: Arc<Mutex<lan::Nearby>>,
    pub admin: String,
    pub test: bool,
    pub exit: CancellationToken,
    config: Arc<tokio::sync::Mutex<()>>,
    unlock: Arc<Mutex<crate::vault::Session>>,
}
#[derive(Clone)]
pub struct Endpoint {
    pub server: Server,
    pub origin: String,
    pub host: bool,
    pub setup: bool,
    pub cancel: CancellationToken,
}
impl Server {
    pub async fn start(test: bool) -> Result<(Self, String)> {
        let room = Arc::new(Mutex::new(Room::new(test)));
        let exit = CancellationToken::new();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let nearby = Arc::new(Mutex::new(lan::Nearby::default()));
        let known = if test {
            Default::default()
        } else {
            crate::known::start(room.clone(), exit.clone(), nearby.clone())
        };
        let host_name = if test {
            Some("LanBridge Test".into())
        } else {
            crate::names::host_name()
        };
        let server = Self {
            desktop: Default::default(),
            known,
            runtime: tokio::runtime::Handle::current(),
            host_name,
            room,
            nearby,
            admin: secret(),
            test,
            exit,
            config: Default::default(),
            unlock: Default::default(),
        };
        let address = format!("http://{}", listener.local_addr()?);
        let endpoint = Endpoint {
            server: server.clone(),
            host: true,
            origin: address.clone(),
            setup: false,
            cancel: server.exit.clone(),
        };
        spawn_listener(listener, endpoint, None, None);
        let s = server.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {_=s.exit.cancelled()=>break,_=sleep(Duration::from_millis(400))=>{}}
                s.room.lock().unwrap().tick();
            }
        });
        Ok((server, address))
    }
    pub fn load_identity(&self, addr: Ipv4Addr) -> Result<identity::Identity> {
        let mut session = self
            .unlock
            .lock()
            .map_err(|_| anyhow::anyhow!("授权状态不可用，请重启近传"))?;
        ensure!(!self.exit.is_cancelled(), "近传已退出");
        let result = identity::load(addr, self.test, &mut session);
        if self.exit.is_cancelled() {
            session.clear();
            anyhow::bail!("近传已退出")
        }
        result
    }
    pub fn refresh_desktop(&self) {
        if let Some(ctx) = self.desktop.get() {
            ctx.request_repaint();
        }
    }

    // Only the local window and the authenticated host API can decide a request.
    // This path stays available while the transfer worker is busy.
    pub fn decide_pairing(&self, id: &str, op: &str) -> Result<(), &'static str> {
        if !matches!(op, "allow" | "reverify" | "reject") {
            return Err("操作无效");
        }
        let allow = op != "reject";
        let (desktop_ip, lookup_ip) = {
            let mut r = self.room.lock().unwrap();
            r.tick();
            r.action("host", op, id, "", "")?;
            (r.desktop_ip(id), r.lookup_ip(id))
        };
        self.refresh_desktop();
        if allow && !self.test {
            let _guard = self.runtime.enter();
            if let Some(ip) = desktop_ip {
                crate::known::remember_incoming(self.known.clone(), ip);
            }
            if let Some(ip) = lookup_ip {
                let room = self.room.clone();
                let id = id.to_owned();
                tokio::spawn(async move {
                    if let Some(name) = crate::names::resolve(ip).await {
                        room.lock().unwrap().set_network_name(&id, &name);
                    }
                });
            }
        }
        Ok(())
    }
    pub fn shutdown(&self) {
        self.exit.cancel();
        self.room.lock().unwrap().clear();
        // A pending authentication runs on a worker; it drops its own copy on completion.
        if let Ok(mut session) = self.unlock.try_lock() {
            session.clear();
        }
    }
    // Keep a browser from starting another share between the desktop's final
    // idle check and the update restart. Dropping the guard restores access.
    pub fn reserve_update(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let guard = self.config.clone().try_lock_owned().ok()?;
        let room = self.room.lock().ok()?;
        (room.session.is_none()
            && room.pin.is_none()
            && room.devices.is_empty()
            && room.pending.is_empty()
            && room.items.is_empty()
            && room.parts.is_empty())
        .then_some(guard)
    }

    pub async fn configure(&self, op: &str, ip: &str) -> Result<()> {
        let _config = self.config.lock().await;
        ensure!(!self.exit.is_cancelled(), "近传已退出");
        if op == "off" {
            self.room.lock().unwrap().clear();
            return Ok(());
        }
        let resume = if op == "expand" {
            let Some(saved) = self.room.lock().unwrap().expand()? else {
                return Ok(());
            };
            Some(saved)
        } else {
            None
        };
        let net = lan::networks(self.test)
            .into_iter()
            .find(|n| resume.map_or_else(|| n.ip.to_string() == ip, |saved| n.ip == saved))
            .context("找不到网卡，请刷新")?;
        let addr = net.ip;
        let setup = op == "certificate";
        {
            let r = self.room.lock().unwrap();
            ensure!(r.devices.is_empty() && r.pin.is_none(), "请先结束共享");
            if op == "trust" {
                ensure!(
                    r.session
                        .as_ref()
                        .is_some_and(|s| s.setup.is_some() && s.net.ip == addr),
                    "证书设置已结束"
                )
            }
        }
        // Keychain and local authentication can block while macOS prompts the user.
        // Never hold the room lock or block the AppKit thread during authentication.
        let server = self.clone();
        let id = tokio::task::spawn_blocking(move || server.load_identity(addr)).await??;
        ensure!(!self.exit.is_cancelled(), "近传已退出");
        let listener = TcpListener::bind((addr, 0)).await?;
        let socket = listener.local_addr()?;
        let origin = format!("{}://{}", if setup { "http" } else { "https" }, socket);
        let cancel = CancellationToken::new();
        let endpoint = Endpoint {
            server: self.clone(),
            origin: origin.clone(),
            host: false,
            setup,
            cancel: cancel.clone(),
        };
        let config=setup.then(||json!({"url":format!("{origin}/"),"ip":addr,"name":id.name,
            "fingerprint":identity::digest(&id.root),"validUntil":id.until,"visits":0,"downloads":0,"response":null}));
        {
            let mut r = self.room.lock().unwrap();
            ensure!(!self.exit.is_cancelled(), "近传已退出");
            r.clear();
            r.recent.clear();
            r.session = Some(Session {
                net: net.clone(),
                address: origin,
                port: socket.port(),
                root: id.root,
                fingerprint: id.fingerprint,
                setup: config,
                cancel,
            });
            if setup {
                r.invite = Instant::now() + Duration::from_secs(480)
            } else {
                r.open();
                r.record("开启配对")
            }
        }
        spawn_listener(listener, endpoint, Some(net), (!setup).then_some(id.tls));
        Ok(())
    }
}

fn spawn_listener(
    listener: TcpListener,
    endpoint: Endpoint,
    net: Option<lan::Network>,
    tls: Option<TlsAcceptor>,
) {
    tokio::spawn(serve(listener, endpoint, net, tls));
}

async fn serve(
    listener: TcpListener,
    endpoint: Endpoint,
    net: Option<lan::Network>,
    tls: Option<TlsAcceptor>,
) {
    let limits = Arc::new(Semaphore::new(if endpoint.setup { 12 } else { 48 }));
    let router = Router::new()
        .fallback(http::handler)
        .with_state(endpoint.clone());
    loop {
        let accepted = tokio::select! {biased; _=endpoint.cancel.cancelled()=>break,conn=listener.accept()=>conn};
        let Ok((stream, peer)) = accepted else {
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        let std::net::IpAddr::V4(ip) = peer.ip() else {
            continue;
        };
        if net.as_ref().is_some_and(|n| !n.accepts(ip)) {
            continue;
        }
        let Ok(permit) = limits.clone().try_acquire_owned() else {
            continue;
        };
        let _ = stream.set_nodelay(true);
        let router = router.clone().layer(Extension(ip));
        let ep = endpoint.clone();
        let tls = tls.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let connection = async {
                if let Some(tls) = tls {
                    let start = Instant::now();
                    {
                        let mut r = ep.server.room.lock().unwrap();
                        let elapsed = r.mark.map_or(String::new(), |m| {
                            format!(" · 距手动标记 {} ms", m.elapsed().as_millis())
                        });
                        r.record(format!("已连到主机{elapsed}"));
                    }
                    let handshake = timeout(Duration::from_secs(12), tls.accept(stream)).await;
                    let elapsed = start.elapsed().as_millis();
                    if let Ok(Ok(stream)) = handshake {
                        ep.server
                            .room
                            .lock()
                            .unwrap()
                            .record(format!("已建立 HTTPS 连接 · {elapsed} ms"));
                        http1(stream, router).await
                    } else {
                        ep.server
                            .room
                            .lock()
                            .unwrap()
                            .record(format!("HTTPS 握手未完成 · {elapsed} ms"))
                    }
                } else {
                    http1(stream, router).await
                }
            };
            tokio::select! {_=connection=>{},_=ep.cancel.cancelled()=>{}}
        });
    }
}
async fn http1<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static>(
    io: T,
    app: Router,
) {
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(Duration::from_secs(15))
        .serve_connection(TokioIo::new(io), TowerToHyperService::new(app))
        .await;
}
