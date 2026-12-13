//! Native client for the same authenticated API used by the browser.
use crate::{
    attachments::{self, Source},
    lan::Peer,
    room::{self, LIMIT},
};
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{
    Certificate,
    blocking::{Client, RequestBuilder, Response},
};
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Write},
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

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
    fn connect(peer: Peer, pin: &str, computer: Option<&str>) -> Result<Self> {
        // The user compares the root fingerprint before joining. Only this
        // client trusts it; the OS trust store is never modified.
        let client = Self::client()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .add_root_certificate(Certificate::from_der(&peer.root)?)
            .build()?;
        let mut api = Self {
            client,
            origin: format!("https://{}", peer.addr),
            token: String::new(),
        };
        let name = if cfg!(windows) { "Windows" } else { "Mac" };
        let mut request = api
            .post("join", pin)
            .header("X-Device", name)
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
        json(self.post("state", "").send()?)
    }
    fn download(&self, id: &str, size: u64) -> Result<Response> {
        ensure!(size <= LIMIT, "文件过大");
        let form = format!("session={}&id={}", encode(&self.token), encode(id));
        let response = checked(
            self.post("download", "")
                .header("Content-Type", "application/x-www-form-urlencoded")
                .timeout(Duration::from_secs(1800))
                .body(form)
                .send()?,
        )?;
        ensure!(response.content_length() == Some(size), "下载大小不匹配");
        Ok(response)
    }
    fn copy_image(&self, id: &str, size: u64) -> Result<eframe::egui::ColorImage> {
        ensure!(size <= attachments::MAX_COPY, "图片过大，请另存为文件");
        let mut bytes = Vec::new();
        self.download(id, size)?
            .take(size)
            .read_to_end(&mut bytes)?;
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
                checked(request("text", "").body(text).send()?)?;
            }
            Command::Upload(source, target) => {
                ensure!(generation == target, "共享会话已变化，请重新确认");
                let name = source.name();
                ensure!(room::filename(name), "文件名无效");
                let body = match &source {
                    Source::Path(path) => {
                        let file = File::open(path)?;
                        let info = file.metadata()?;
                        ensure!(
                            info.is_file() && info.len() <= LIMIT,
                            "请检查文件类型和大小"
                        );
                        reqwest::blocking::Body::sized(file, info.len())
                    }
                    Source::Clipboard { png, .. } => reqwest::blocking::Body::sized(
                        std::io::Cursor::new(png.clone()),
                        png.len() as u64,
                    ),
                };
                checked(
                    request("send", &encode(name))
                        .timeout(Duration::from_secs(1800))
                        .body(body)
                        .send()?,
                )?;
            }
            Command::Save(id, path, size) => {
                let response = self.download(&id, size)?;
                let mut tmp =
                    tempfile::NamedTempFile::new_in(path.parent().context("请选择保存目录")?)?;
                let n = std::io::copy(&mut response.take(size), &mut tmp)?;
                ensure!(n == size, "文件未传完整");
                tmp.flush()?;
                tmp.persist_noclobber(path)
                    .context("无法保存，请选择未占用的文件名")?;
            }
            _ => bail!("无效操作"),
        }
        Ok(())
    }
}

// Every tab has its own API, queue and poller. No command can fall back to
// the host or to another guest when a network connection disappears.
pub enum Target {
    Local { origin: String, token: String },
    Remote(Peer, String, Option<String>),
}
pub type Commands = Sender<(Command, String)>;
pub fn worker(target: Target) -> (Commands, Receiver<Update>) {
    let (tx, rx) = mpsc::channel();
    let (output, updates) = mpsc::channel();
    thread::spawn(move || {
        let remote = matches!(target, Target::Remote(..));
        let api = match target {
            Target::Local { origin, token } => Api::client()
                .build()
                .map(|client| Api {
                    client,
                    origin,
                    token,
                })
                .map_err(Into::into),
            Target::Remote(peer, pin, computer) => Api::connect(peer, &pin, computer.as_deref()),
        };
        let api = match api {
            Ok(api) => api,
            Err(error) => {
                let _ = output.send(Update::Closed(format!("连接失败：{error}")));
                return;
            }
        };
        let mut failures = 0;
        loop {
            match api.state() {
                Ok(state) => {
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
            let (cmd, generation): (Command, String) =
                match rx.recv_timeout(Duration::from_millis(800)) {
                    Ok(c) => c,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
            let text = matches!(cmd, Command::Text(_));
            let result = match cmd {
                Command::Leave if remote => break,
                Command::CopyImage(id, size) => api.copy_image(&id, size).map(|image| {
                    let _ = output.send(Update::Image(image));
                }),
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
    use crate::server::Server;
    #[test]
    fn collapsed_invitation_only_refreshes_on_expansion() -> Result<()> {
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (server, origin) = rt.block_on(Server::start(true))?;
        let host = Api {
            client: Api::client().build()?,
            origin,
            token: server.admin.clone(),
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
    fn desktop_to_desktop() -> Result<()> {
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (server, origin) = rt.block_on(Server::start(true))?;
        let host = Api {
            client: Api::client().build()?,
            origin,
            token: server.admin.clone(),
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
        assert!(Api::connect(invalid, pin, None).is_err());
        let computer = "工作室的 MacBook Pro · 研发与设计 (2026)";
        let guest = Api::connect(peer, pin, Some(computer))?;
        let request = &host.state()?["requests"][0];
        assert_eq!(request["name"], computer);
        let waiting = guest.state()?;
        assert!(!waiting.to_string().contains(computer));
        assert_eq!(waiting["code"], request["code"]);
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
            host.copy_image(image["id"].as_str().unwrap(), shot.len)?
                .size,
            [2, 2]
        );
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
        host.send(Command::Act("off", String::new()), generation)?;
        assert!(guest.state().is_err());
        server.exit.cancel();
        Ok(())
    }
}
