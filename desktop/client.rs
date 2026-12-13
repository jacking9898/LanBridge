//! Native client for the same authenticated API used by the browser.
mod keys;
mod transfer;
use crate::{
    attachments::{self, Source},
    lan::Peer,
    room::LIMIT,
};
use crate::{
    seal,
    server::Server,
    trust::{Check, Proof},
};
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{
    Certificate,
    blocking::{Client, RequestBuilder, Response},
};
use serde_json::Value;
use std::cell::RefCell;
use std::{
    io::Read,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};
pub use transfer::Progress;

pub enum Command {
    Act(&'static str, String),
    Leave,
    Rename(String, String),
    Text(String),
    Upload(Source, String),
    CopyImage(String, u64),
    Save(String, PathBuf, u64),
}
pub enum Update {
    Progress(Progress),
    State(Value),
    Closed(String),
    Done(Result<()>, bool),
    Image(eframe::egui::ColorImage),
    Notice(String),
}

struct Api {
    client: Client,
    origin: String,
    token: String,
    updates: Option<Sender<Update>>,
    keys: RefCell<keys::Session>,
    targets: Vec<String>,
}
fn checked(response: Response) -> Result<Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    let mut detail = String::new();
    response.take(512).read_to_string(&mut detail)?;
    bail!("请求未完成：{}", detail)
}
fn json(response: Response) -> Result<Value> {
    let mut bytes = vec![];
    checked(response)?.take(6 << 20).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
fn encode(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}
impl Api {
    fn client() -> reqwest::blocking::ClientBuilder {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(10))
    }
    fn connect(peer: Peer, pin: &str, computer: Option<&str>, server: &Server) -> Result<Self> {
        // Constrain HTTPS to the exact root checked in the pairing dialog.
        let client = Self::client()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .add_root_certificate(Certificate::from_der(&peer.root)?)
            .build()?;
        let ip = crate::lan::networks(server.test)
            .first()
            .context("没有可用的本机网络")?
            .ip;
        let id = server.load_identity(ip)?;
        let secret = seal::generate();
        let public = seal::public(&secret);
        let mut api = Self {
            client,
            origin: format!("https://{}", peer.addr),
            token: String::new(),
            updates: None,
            keys: Default::default(),
            targets: vec![],
        };
        api.keys.borrow_mut().secret = Some(secret);
        let name = if cfg!(windows) { "Windows" } else { "Mac" };
        let mut request = api
            .post("join", pin)
            .header("X-Device", name)
            .header("X-Public-Key", &public)
            .header("X-LanBridge-Proof", "1")
            .header("X-File-Limit", LIMIT)
            .header("X-LanBridge-Desktop", "1");
        if let Some(name) = computer {
            request = request.header("X-LanBridge-Computer", encode(name));
        }
        let result = json(request.send()?)?;
        let token = result["token"].as_str().context("配对响应异常")?;
        ensure!(
            token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "配对响应异常"
        );
        api.token = token.to_owned();
        if result["seal"] != 1 {
            let _ = api.post("leave", "").send();
            bail!("请升级主机，两端都需支持加密");
        }
        let prove = || -> Result<()> {
            ensure!(
                result["proof"] == true,
                "请将主机也升级到 alpha.15 或更高版本"
            );
            let proof = Proof::sign(&id, &peer.fingerprint(), &api.token, &public)?;
            checked(
                api.post("prove", "")
                    .body(serde_json::to_vec(&proof)?)
                    .send()?,
            )?;
            Ok(())
        };
        if let Err(e) = prove() {
            let _ = api.post("leave", "").send();
            return Err(e);
        }
        api.keys.borrow_mut().local_certificate = Some(crate::identity::digest(&id.root));
        Ok(api)
    }
    fn post(&self, op: &str, val: &str) -> RequestBuilder {
        self.client
            .post(format!("{}/api/{op}", self.origin))
            .header("Origin", &self.origin)
            .header("X-Session", &self.token)
            .header("X-Value", val)
    }
    fn state(&self) -> Result<Value> {
        self.unlock(json(self.post("state", "").send()?)?)
    }
    fn download_from(
        &self,
        id: &str,
        size: u64,
        offset: u64,
        generation: &str,
    ) -> Result<Response> {
        ensure!(size <= seal::wire_size(LIMIT), "文件过大");
        let form = format!("session={}&id={}", encode(&self.token), encode(id));
        let mut request = self
            .post("download", "")
            .header("X-Generation", generation)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .timeout(Duration::from_secs(1800))
            .body(form);
        if offset > 0 {
            request = request.header("X-Offset", offset);
        }
        let response = checked(request.send()?)?;
        if offset > 0 {
            ensure!(
                response.status() == reqwest::StatusCode::PARTIAL_CONTENT
                    && response
                        .headers()
                        .get("content-range")
                        .and_then(|v| v.to_str().ok())
                        == Some(&format!("bytes {offset}-{}/{}", size - 1, size)),
                "续传位置不匹配"
            );
        }
        ensure!(
            response.content_length() == Some(size - offset),
            "下载大小不匹配"
        );
        Ok(response)
    }
    fn copy_image(
        &self,
        id: &str,
        size: u64,
        generation: &str,
    ) -> Result<eframe::egui::ColorImage> {
        ensure!(size <= attachments::MAX_COPY, "图片过大，请另存为文件");
        let mut bytes = Vec::new();
        self.receive(id, size, generation, &mut bytes, None)?;
        ensure!(bytes.len() as u64 == size, "图片未传完整");
        attachments::decoded_image(&bytes).context("图片解码失败，请另存为文件")
    }
    fn send(&self, cmd: Command, generation: &str) -> Result<()> {
        let request = |op, value: &str| self.post(op, value).header("X-Generation", generation);
        match cmd {
            Command::Act(op, value) => {
                checked(
                    request(op, &value)
                        .timeout(Duration::from_secs(90))
                        .send()?,
                )?;
            }
            Command::Rename(id, name) => {
                checked(
                    request("rename", &id)
                        .header("X-Name", encode(&name))
                        .send()?,
                )?;
            }
            Command::Text(text) => {
                ensure!(!text.trim().is_empty(), "请输入文字");
                let (sealed, _) = self.prepare(generation, "text", text.len() as u64, &text)?;
                checked(
                    request("text", "")
                        .body(serde_json::to_vec(&sealed)?)
                        .send()?,
                )?;
            }
            Command::Upload(source, target) => {
                ensure!(generation == target, "共享会话已变化，请重新确认");
                self.upload(source, generation)?;
            }
            Command::Save(id, path, size) => self.save(&id, &path, size, generation)?,
            _ => bail!("无效操作"),
        }
        Ok(())
    }
}

// Every tab has its own API, queue and poller. No command can fall back to
// the host or to another guest when a network connection disappears.
pub enum Target {
    Local { origin: String, token: String },
    Remote(Peer, String, Check),
}
pub type Commands = Sender<(Command, String, Vec<String>)>;
pub fn worker(target: Target, server: Server) -> (Commands, Receiver<Update>) {
    let (tx, rx) = mpsc::channel();
    let (output, updates) = mpsc::channel();
    thread::spawn(move || {
        let remote = matches!(target, Target::Remote(..));
        let mut pending = None;
        let api = match target {
            Target::Local { origin, token } => Api::client()
                .build()
                .map(|client| Api {
                    client,
                    origin,
                    token,
                    updates: None,
                    keys: Default::default(),
                    targets: vec![],
                })
                .map_err(Into::into),
            Target::Remote(peer, pin, check) => {
                if server.room.lock().unwrap().trust.peer(&peer).ok().as_ref() != Some(&check) {
                    let _ = output.send(Update::Closed(
                        "证书记录已变化或无法读取，请重新核对".into(),
                    ));
                    return;
                }
                pending = Some(check);
                Api::connect(peer, &pin, server.host_name.as_deref(), &server)
            }
        };
        let mut api = match api {
            Ok(api) => api,
            Err(error) => {
                let _ = output.send(Update::Closed(format!("连接失败：{error}")));
                return;
            }
        };
        api.updates = Some(output.clone());
        let mut failures = 0;
        loop {
            match api.state() {
                Ok(state) => {
                    if state["connected"] == true
                        && let Some(check) = pending.take()
                        && server.room.lock().unwrap().trust.commit(&check).is_err()
                    {
                        let _ = output.send(Update::Closed(
                            "证书记录已变化或无法保存，请重新核对".into(),
                        ));
                        break;
                    }
                    failures = 0;

                    if output.send(Update::State(state)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    failures += 1;
                    if failures >= 3 || e.to_string().contains("连接无效") {
                        if remote {
                            let _ =
                                output.send(Update::Closed("远程共享已结束或连接已断开".into()));
                            break;
                        }
                        let _ = output.send(Update::Notice("无法连接本机服务".into()));
                    }
                }
            }
            let (cmd, generation, targets): (Command, String, Vec<String>) =
                match rx.recv_timeout(Duration::from_millis(800)) {
                    Ok(c) => c,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
            api.targets = targets;
            let text = matches!(cmd, Command::Text(_));
            let result = match cmd {
                Command::Leave if remote => break,
                Command::CopyImage(id, size) => {
                    api.copy_image(&id, size, &generation).map(|image| {
                        let _ = output.send(Update::Image(image));
                    })
                }
                cmd => api.send(cmd, &generation),
            };
            if output.send(Update::Done(result, text)).is_err() {
                break;
            }
        }
        if remote {
            let _ = api.post("leave", "").timeout(Duration::from_secs(2)).send();
            let _ = output.send(Update::Closed("已断开远程共享".into()));
        }
    });
    (tx, updates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room;
    #[test]
    fn collapsed_invitation_only_refreshes_on_expansion() -> Result<()> {
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (server, origin) = rt.block_on(Server::start(true))?;
        let host = Api {
            client: Api::client().build()?,
            origin,
            token: server.admin.clone(),
            updates: None,
            keys: Default::default(),
            targets: vec![],
        };
        host.send(Command::Act("on", "127.0.0.1".into()), "")?;
        let state = host.state()?;
        let generation = state["generation"].as_str().unwrap();
        let act = |op| host.send(Command::Act(op, String::new()), generation);
        assert_eq!(state["inviteCollapsed"], false);
        act("collapse")?;
        assert_eq!(host.state()?["inviteCollapsed"], true);
        act("expand")?;
        let existing = host.state()?;
        assert!(existing["pin"] == state["pin"] && existing["address"] == state["address"]);
        act("collapse")?;
        server.room.lock().unwrap().invite = std::time::Instant::now();
        let expired = host.state()?;
        assert_eq!(expired["inviteCollapsed"], true);
        assert!(expired["pin"].is_null() && expired["address"].is_null());
        assert!(server.room.lock().unwrap().session.is_none());
        act("expand")?;
        let restarted = host.state()?;
        assert!(restarted["pin"].is_string() && restarted["address"].is_string());
        assert_eq!(restarted["inviteCollapsed"], false);
        assert_ne!(restarted["generation"], state["generation"]);
        server.shutdown();
        Ok(())
    }
    #[test]
    #[ignore = "Writes more than 8 GiB of temporary files"]
    fn large_encrypted_transfer() -> Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (server, _) = rt.block_on(Server::start(true))?;
        rt.block_on(server.configure("on", "127.0.0.1"))?;
        let (peer, pin) = {
            let r = server.room.lock().unwrap();
            let s = r.session.as_ref().unwrap();
            (
                Peer {
                    addr: (s.net.ip, s.port).into(),
                    root: s.root.clone(),
                    platform: "Mac",
                },
                r.pin.clone().unwrap(),
            )
        };
        let mut client = Api::connect(peer, &pin, None, &server)?;
        {
            let mut r = server.room.lock().unwrap();
            let id = r.requests()[0]["id"].as_str().unwrap().to_owned();
            r.action("host", "allow", &id, "", "").unwrap();
        }
        let state = client.state()?;
        let generation = state["generation"].as_str().unwrap();
        client.targets = vec![state["hostKey"].as_str().unwrap().into()];
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("large.bin");
        let dest = dir.path().join("copy.bin");
        let length = room::LEGACY_LIMIT + 37;
        let mut source = std::fs::File::create(&src)?;
        source.set_len(length)?;
        for offset in [0, room::LEGACY_LIMIT - 4, length - 8] {
            source.seek(SeekFrom::Start(offset))?;
            source.write_all(b"boundary")?;
        }
        drop(source);
        client.upload(Source::Path(src.clone()), generation)?;
        let state = client.state()?;
        let item = &state["items"][0];
        assert_eq!(item["size"], length);
        client.save(item["id"].as_str().unwrap(), &dest, length, generation)?;
        let mut original = std::fs::File::open(src)?;
        let mut saved = std::fs::File::open(dest)?;
        assert_eq!(saved.metadata()?.len(), length);
        let mut a = vec![0; room::IO_BUFFER];
        let mut b = vec![0; room::IO_BUFFER];
        let mut remaining = length;
        while remaining > 0 {
            let n = remaining.min(a.len() as u64) as usize;
            original.read_exact(&mut a[..n])?;
            saved.read_exact(&mut b[..n])?;
            assert!(a[..n] == b[..n]);
            remaining -= n as u64;
        }
        server.shutdown();
        Ok(())
    }

    #[test]
    fn desktop_to_desktop() -> Result<()> {
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (server, origin) = rt.block_on(Server::start(true))?;
        let mut host = Api {
            client: Api::client().build()?,
            origin,
            token: server.admin.clone(),
            updates: None,
            keys: Default::default(),
            targets: vec![],
        };
        host.send(Command::Act("on", "127.0.0.1".into()), "")?;
        let state = host.state()?;
        let pin = state["pin"].as_str().context("no pin")?;
        let root = server
            .room
            .lock()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .root
            .clone();
        let peer = Peer {
            addr: state["address"]
                .as_str()
                .unwrap()
                .trim_start_matches("https://")
                .parse()?,
            root,
            platform: "Mac",
        };
        let mut invalid = peer.clone();
        invalid.root[0] ^= 1;
        assert!(Api::connect(invalid, pin, None, &server).is_err());
        let computer = "工作室的 MacBook Pro · 研发与设计 (2026)";
        let mut guest = Api::connect(peer.clone(), pin, Some(computer), &server)?;
        let request = &host.state()?["requests"][0];
        assert_eq!(request["name"], computer);
        let waiting = guest.state()?;
        assert!(!waiting.to_string().contains(computer));
        assert_eq!(waiting["code"], request["code"]);
        assert!(request["certificate"].is_string());
        assert_eq!(waiting["localCertificate"], request["certificate"]);
        assert_eq!(request["known"], false);
        assert!(waiting.get("hostName").is_none());
        host.send(
            Command::Act("allow", request["id"].as_str().unwrap().into()),
            "",
        )?;
        assert_eq!(host.state()?["devices"][0]["name"], computer);
        assert!(!guest.state()?.to_string().contains(computer));
        assert!(!host.state()?["recent"].to_string().contains(computer));
        host.send(
            Command::Rename(request["id"].as_str().unwrap().into(), "我的电脑".into()),
            "",
        )?;
        assert_eq!(guest.state()?["self"], "我的电脑");
        assert_eq!(guest.state()?["hostName"], "LanBridge Test");
        assert!(
            server
                .room
                .lock()
                .unwrap()
                .desktop_ip(request["id"].as_str().unwrap())
                .is_some()
        );
        let generation = state["generation"].as_str().unwrap();
        assert!(
            guest
                .send(Command::Act("collapse", String::new()), generation)
                .is_err()
        );
        host.send(Command::Act("collapse", String::new()), generation)?;
        server.room.lock().unwrap().invite = std::time::Instant::now();
        for _ in 0..3 {
            let folded = host.state()?;
            assert!(folded["pin"].is_null() && folded["inviteCollapsed"] == true);
            assert_eq!(guest.state()?["connected"], true);
        }
        host.send(Command::Act("expand", String::new()), generation)?;
        let reopened = host.state()?;
        assert!(reopened["pin"].is_string() && reopened["inviteCollapsed"] == false);
        assert_eq!(reopened["address"], state["address"]);
        guest.send(Command::Rename(String::new(), "客厅电脑".into()), "")?;
        assert_eq!(host.state()?["devices"][0]["name"], "客厅电脑");
        let s = guest.state()?;
        let generation = s["generation"].as_str().unwrap();
        guest.targets = vec![s["hostKey"].as_str().unwrap().into()];
        host.targets = vec![s["ownKey"].as_str().unwrap().into()];
        guest.send(Command::Text("桌面互传".into()), generation)?;
        assert_eq!(host.state()?["items"][0]["text"], "桌面互传");
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("照片.bin");
        let target = dir.path().join("copy.bin");
        let payload = vec![71; 256000];
        std::fs::write(&source, &payload)?;
        host.send(
            Command::Upload(Source::Path(source), generation.into()),
            generation,
        )?;
        let file = &guest.state()?["items"][0];
        guest.send(
            Command::Save(
                file["id"].as_str().unwrap().into(),
                target.clone(),
                file["size"].as_u64().unwrap(),
            ),
            generation,
        )?;
        assert_eq!(std::fs::read(target)?, payload);
        let pixels = arboard::ImageData {
            width: 2,
            height: 2,
            bytes: vec![127; 16].into(),
        };
        let attachments::Import::Files(mut shots) =
            attachments::prepare(attachments::Input::Pixels(pixels))?
        else {
            panic!()
        };
        let shot = shots.remove(0);
        assert!(
            guest
                .send(
                    Command::Upload(shot.source.clone(), "stale".into()),
                    generation
                )
                .is_err()
        );
        guest.send(Command::Upload(shot.source, generation.into()), generation)?;
        let image = &host.state()?["items"][0];
        assert!(image["name"].as_str().unwrap().ends_with(".png"));
        assert_eq!(
            host.copy_image(image["id"].as_str().unwrap(), shot.len, generation)?
                .size,
            [2, 2]
        );
        // Exercise the real HTTPS server, including replay of both acknowledgements.
        use base64::{Engine, engine::general_purpose::STANDARD};
        let (envelope, content) =
            guest.prepare(generation, "file", room::PART + 3, "resume.bin")?;
        let header = STANDARD.encode(serde_json::to_vec(&envelope)?);
        let upload_id = envelope.id;
        let part = |api: &Api, offset: u64, bytes: Vec<u8>, session: &str| {
            let bytes = content
                .block(1 + offset / room::PART, &bytes, true)
                .unwrap();
            api.post("part", "")
                .header("X-Seal", &header)
                .header("X-Generation", session)
                .header("X-Offset", offset)
                .header("X-Total", room::PART + 3)
                .header("X-Upload", &upload_id)
                .body(bytes)
                .send()
        };
        let previous = host.state()?["items"].as_array().unwrap().len();
        assert!(
            !part(&guest, room::PART, vec![3; 3], generation)?
                .status()
                .is_success()
        );
        assert!(
            !part(&guest, room::PART, vec![3; 3], "stale")?
                .status()
                .is_success()
        );
        for _ in 0..2 {
            let ack = json(part(&guest, 0, vec![42; room::PART as usize], generation)?)?;
            assert_eq!(ack["next"], room::PART);
            assert_eq!(host.state()?["items"].as_array().unwrap().len(), previous);
            assert_eq!(host.state()?["incoming"][0]["bytes"], room::PART);
        }
        assert!(
            !part(&host, room::PART, vec![3; 3], generation)?
                .status()
                .is_success()
        );
        assert!(
            !part(&guest, room::PART, vec![3; 2], generation)?
                .status()
                .is_success()
        );
        for _ in 0..2 {
            let ack = json(part(&guest, room::PART, vec![3; 3], generation)?)?;
            assert_eq!(ack["next"], room::PART + 3);
            assert_eq!(
                host.state()?["items"].as_array().unwrap().len(),
                previous + 1
            );
        }
        let active = host.state()?;
        let item_id = active["items"][0]["id"].as_str().unwrap();
        let mut bytes = vec![];
        let wire = seal::wire_size(room::PART + 3);
        host.download_from(item_id, wire, room::PART + 16, generation)?
            .read_to_end(&mut bytes)?;
        assert_eq!(content.block(2, &bytes, false)?, [3, 3, 3]);
        let mut clear = Vec::new();
        host.receive(item_id, room::PART + 3, generation, &mut clear, None)?;
        assert_eq!(&clear[room::PART as usize - 1..], &[42, 3, 3, 3]);
        assert!(
            !server
                .room
                .lock()
                .unwrap()
                .state("host")
                .to_string()
                .contains("resume.bin")
        );
        assert!(
            host.download_from(item_id, room::PART + 3, 1, "wrong")
                .is_err()
        );
        // A second approved guest with the same IP cannot list or fetch it.
        let another = Api::connect(peer, active["pin"].as_str().unwrap(), None, &server)?;
        let pending = host.state()?;
        assert_eq!(pending["requests"][0]["known"], true);
        host.send(
            Command::Act(
                "allow",
                pending["requests"][0]["id"].as_str().unwrap().into(),
            ),
            generation,
        )?;
        let outsider = another.state()?;
        assert_eq!(outsider["items"], serde_json::json!([]));
        assert!(another.download_from(item_id, wire, 0, generation).is_err());
        assert!(
            !another
                .post("local-key", "")
                .header("X-Generation", generation)
                .send()?
                .status()
                .is_success()
        );
        assert!(
            !another
                .post("send", "plain")
                .header("X-Generation", generation)
                .body("plain")
                .send()?
                .status()
                .is_success()
        );
        // A host can inspect the relay storage, but it has no recipient key
        // for guest-to-guest transfers. Test the stored bytes and UI separately.
        let old_targets = std::mem::replace(
            &mut guest.targets,
            vec![outsider["ownKey"].as_str().unwrap().into()],
        );
        let private = dir.path().join("private.bin");
        for bytes in [b"guest-only data".as_slice(), b"".as_slice()] {
            std::fs::write(&private, bytes)?;
            guest.send(
                Command::Upload(Source::Path(private.clone()), generation.into()),
                generation,
            )?;
            let incoming = another.state()?;
            let id = incoming["items"][0]["id"].as_str().unwrap();
            let size = bytes.len() as u64;
            assert_eq!(incoming["items"][0]["name"], "private.bin");
            assert!(
                !host.state()?["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["id"] == id)
            );
            assert!(
                host.download_from(id, seal::wire_size(size), 0, generation)
                    .is_err()
            );
            let mut clear = Vec::new();
            another.receive(id, size, generation, &mut clear, None)?;
            assert_eq!(clear, bytes);
            {
                let r = server.room.lock().unwrap();
                let item = &r.items[0];
                assert!(item.seal.open(&r.host_secret, generation).is_err());
                let path = item.file.as_ref().unwrap().path();
                let mut encrypted = std::fs::read(path)?;
                assert_eq!(encrypted.len(), bytes.len() + 16);
                assert_ne!(encrypted.as_slice(), bytes);
                encrypted[0] ^= 1;
                std::fs::write(path, encrypted)?;
            }
            let bad = dir.path().join("must-not-exist.bin");
            assert!(another.save(id, &bad, size, generation).is_err());
            assert!(!bad.exists());
            guest.send(Command::Act("remove", id.into()), generation)?;
        }
        guest.targets = old_targets;
        // Host and guest have the same IP in this test. Only the sending
        // session owns an item, even when the host is the receiver.
        let shared = host.state()?;
        for item in shared["items"].as_array().unwrap() {
            let (sender, receiver) = if item["mine"] == true {
                (&host, &guest)
            } else {
                (&guest, &host)
            };
            let id = item["id"].as_str().unwrap();
            let remove = || Command::Act("remove", id.to_owned());
            assert!(receiver.send(remove(), generation).is_err());
            assert!(sender.send(remove(), generation).is_ok());
        }
        assert_eq!(guest.state()?["items"].as_array().unwrap().len(), 0);
        json(part(&guest, 0, vec![42; room::PART as usize], generation)?)?;
        guest.send(Command::Act("abort", upload_id.clone()), generation)?;
        assert!(server.room.lock().unwrap().parts.is_empty());
        json(part(&guest, 0, vec![42; room::PART as usize], generation)?)?;
        for p in server.room.lock().unwrap().parts.values_mut() {
            p.updated -= Duration::from_secs(301);
        }
        assert_eq!(host.state()?["incoming"], serde_json::json!([]));
        json(part(&guest, 0, vec![42; room::PART as usize], generation)?)?;
        host.send(Command::Act("off", String::new()), generation)?;
        assert!(server.room.lock().unwrap().parts.is_empty());
        assert!(guest.state().is_err());
        server.exit.cancel();
        Ok(())
    }
}
