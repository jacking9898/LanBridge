use crate::seal::{self, Envelope};
use tempfile::NamedTempFile as File;

use crate::{identity::digest, lan::Network, names};
use rand::{Rng, RngCore};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io::Write,
    net::Ipv4Addr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub const LEGACY_LIMIT: u64 = 4 << 30;
pub const LIMIT: u64 = 16 << 30;

// alpha.12 and alpha.13 do not advertise their limit and reject envelopes over 4 GiB.
pub fn send_limit(state: &Value, targets: &[String]) -> u64 {
    if state["connected"] != true {
        return LIMIT;
    }
    let mut limit = state["fileLimit"]
        .as_u64()
        .unwrap_or(LEGACY_LIMIT)
        .min(LIMIT);
    if let Some(devices) = state["devices"].as_array() {
        for device in devices {
            if targets.iter().any(|key| device["key"] == *key) {
                limit = limit.min(device["fileLimit"].as_u64().unwrap_or(LEGACY_LIMIT));
            }
        }
    }
    limit
}
pub const PART: u64 = 4 << 20;
pub const IO_BUFFER: usize = 512 << 10;
pub const CAP: usize = 3;
pub fn secret() -> String {
    let mut bytes = [0; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    digest(&bytes)
}
fn code() -> String {
    format!("{:06}", rand::rngs::OsRng.gen_range(0..1_000_000u32))
}
fn after(s: u64) -> Instant {
    Instant::now() + Duration::from_secs(s)
}
fn left(end: Instant) -> u64 {
    end.saturating_duration_since(Instant::now()).as_secs()
}

pub struct Device {
    certificate: Option<crate::trust::Check>,
    file_limit: u64,
    key: String,
    id: String,
    token: String,
    name: String,
    kind: String,
    desktop: bool,
    custom: bool,
    network_name: Option<String>,
    ip: Ipv4Addr,
    code: String,
    end: Instant,
    pub cancel: CancellationToken,
}
impl Device {
    fn display(&self, host: bool) -> &str {
        // System and DNS names may identify a user. Only show them to the host.
        if host && let Some(label) = &self.network_name {
            return label;
        }
        &self.name
    }
}
// One unfinished upload per sender, scoped to this room generation.
// Only complete parts advance offset. A missing response can safely be retried.
pub struct PartialUpload {
    pub id: String,
    pub seal: Envelope,
    pub size: u64,
    pub file: Arc<File>,
    pub offset: u64,
    pub busy: bool,
    pub started: Instant,
    pub updated: Instant,
}

pub struct Item {
    pub seal: Envelope,
    pub id: String,
    pub owner: String,
    pub size: u64,
    pub file: Option<Arc<File>>,
}
pub struct Session {
    pub net: Network,
    pub address: String,
    pub port: u16,
    pub root: Vec<u8>,
    pub fingerprint: String,
    pub setup: Option<Value>,
    pub cancel: CancellationToken,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
pub struct Room {
    pub trust: crate::trust::Store,
    pub session: Option<Session>,
    pub generation: String,
    pub pin: Option<String>,
    pub pending: Vec<Device>,
    pub devices: Vec<Device>,
    pub items: Vec<Item>,
    pub parts: HashMap<String, PartialUpload>,
    pub host_secret: p256::SecretKey,
    host_key: String,
    pub expiry: Instant,
    pub invite: Instant,
    pub collapsed: bool,
    resume_ip: Option<Ipv4Addr>,
    attempts: VecDeque<Instant>,
    serial: u32,
    pub recent: VecDeque<Value>,
    pub mark: Option<Instant>,
    pub log: PathBuf,
    pub log_failed: bool,
}
impl Room {
    pub fn new(test: bool) -> Self {
        let home = if test {
            std::env::temp_dir()
        } else {
            crate::vault::directory()
                .unwrap_or_default()
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_owned()
        };
        let host_secret = seal::generate();
        Self {
            trust: crate::trust::Store::new(test),
            session: None,
            generation: secret(),
            pin: None,
            pending: vec![],
            devices: vec![],
            items: vec![],
            host_key: seal::public(&host_secret),
            host_secret,
            parts: HashMap::new(),
            expiry: Instant::now(),
            invite: Instant::now(),
            collapsed: false,
            resume_ip: None,
            attempts: VecDeque::new(),
            serial: 0,
            recent: VecDeque::new(),
            mark: None,
            log: home.join("logs/connection.log"),
            log_failed: false,
        }
    }
    // Only call with fixed stages and numeric timings. Never log addresses or session data.
    pub fn record(&mut self, stage: impl Into<String>) {
        let stage = stage.into();
        let now = time::OffsetDateTime::now_utc();
        let stamp = format!(
            "{:02}:{:02}:{:02}.{:03}",
            now.hour(),
            now.minute(),
            now.second(),
            now.millisecond()
        );
        self.recent
            .push_front(json!({"stage":stage,"connection":0,"ip":"","time":stamp}));
        self.recent.truncate(100);
        if !self.log_failed {
            self.log_failed = (|| -> std::io::Result<()> {
                std::fs::create_dir_all(self.log.parent().unwrap())?;
                if self.log.metadata().is_ok_and(|m| m.len() >= 262144) {
                    std::fs::rename(&self.log, self.log.with_extension("log.1"))?;
                }
                writeln!(
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&self.log)?,
                    "{} {stamp} UTC  {stage}",
                    now.date()
                )
            })()
            .is_err()
        }
    }
    pub fn open(&mut self) {
        let mut next = code();
        while self.pin.as_ref() == Some(&next) {
            next = code()
        }
        self.pin = Some(next);
        self.invite = after(300)
    }
    pub fn clear(&mut self) {
        if self.session.take().is_some() {
            self.record("局域网监听结束");
        }
        self.collapsed = false;
        self.resume_ip = None;
        self.generation = secret();
        self.items.clear();
        self.devices.clear();
        self.pin = None;
        self.pending.clear();
        self.attempts.clear();
        self.host_secret = seal::generate();
        self.host_key = seal::public(&self.host_secret);
        self.parts.clear();
        self.mark = None;
        self.serial = 0;
    }
    pub fn tick(&mut self) {
        self.pending.retain(|d| d.end > Instant::now());
        self.parts
            .retain(|_, p| p.busy || p.updated.elapsed() < Duration::from_secs(300));
        if self.session.is_none() {
            return;
        }
        let now = Instant::now();
        if self.devices.is_empty() && self.invite <= now {
            // Preserve the five-minute shutdown of an unused listener.
            // Only the selected interface is needed to start a fresh invitation.
            let resume = self
                .session
                .as_ref()
                .filter(|s| self.collapsed && s.setup.is_none())
                .map(|s| s.net.ip);
            self.clear();
            self.resume_ip = resume;
            self.collapsed = resume.is_some();
        } else if !self.devices.is_empty() && self.expiry <= now {
            self.clear()
        } else if self.pin.is_some() && self.invite <= now {
            self.rotate_invitation()
        }
    }
    fn rotate_invitation(&mut self) {
        if self.collapsed {
            self.pin = None;
        } else {
            self.open();
        }
    }
    pub fn expand(&mut self) -> anyhow::Result<Option<Ipv4Addr>> {
        self.tick();
        anyhow::ensure!(
            self.collapsed && self.devices.len() < CAP,
            "当前邀请不可展开"
        );
        if let Some(ip) = self.resume_ip {
            return Ok(Some(ip));
        }
        self.collapsed = false;
        if self.pin.is_none() {
            self.open();
        }
        Ok(None)
    }
    pub fn owner(&self, token: &str, ip: Ipv4Addr) -> Option<&str> {
        self.devices
            .iter()
            .find(|d| d.token == token && d.ip == ip)
            .map(|d| d.id.as_str())
    }
    pub fn valid(&self, id: &str) -> bool {
        id == "host" || self.devices.iter().any(|d| d.id == id)
    }
    pub fn cancellation(&self, id: &str) -> Option<CancellationToken> {
        if id == "host" {
            self.session.as_ref().map(|s| s.cancel.clone())
        } else {
            self.devices
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.cancel.clone())
        }
    }
    fn taken(&self, name: &str, except: &str) -> bool {
        let lower = name.to_lowercase();
        self.devices.iter().chain(&self.pending).any(|d| {
            d.id != except
                && (d.name.to_lowercase() == lower || d.display(true).to_lowercase() == lower)
        })
    }

    fn unique(&self, base: &str, except: &str) -> String {
        if !self.taken(base, except) {
            return base.to_owned();
        }
        let stem: String = base.chars().take(21).collect();
        for i in 2.. {
            let candidate = format!("{} {i:02}", stem.trim_end());
            if !self.taken(&candidate, except) {
                return candidate;
            }
        }
        unreachable!()
    }

    pub fn desktop_ip(&self, id: &str) -> Option<Ipv4Addr> {
        self.devices
            .iter()
            .find(|d| d.id == id && d.desktop)
            .map(|d| d.ip)
    }
    pub fn lookup_ip(&self, id: &str) -> Option<Ipv4Addr> {
        self.devices
            .iter()
            .find(|d| d.id == id && !d.custom && d.network_name.is_none())
            .map(|d| d.ip)
    }

    pub fn set_network_name(&mut self, id: &str, label: &str) {
        let Some(index) = self
            .devices
            .iter()
            .position(|d| d.id == id && !d.custom && d.network_name.is_none())
        else {
            return;
        };
        self.devices[index].network_name = Some(self.unique(label, id));
    }

    pub fn key(&self, who: &str) -> Option<&str> {
        if who == "host" {
            Some(&self.host_key)
        } else {
            self.devices
                .iter()
                .find(|d| d.id == who)
                .map(|d| d.key.as_str())
        }
    }
    pub fn addressed(&self, who: &str, e: &Envelope) -> bool {
        self.key(who).is_some_and(|k| e.keys.contains_key(k))
    }
    pub fn supports_size(&self, e: &Envelope) -> bool {
        self.devices
            .iter()
            .all(|d| !e.keys.contains_key(&d.key) || e.size <= d.file_limit)
    }
    pub fn accepts(&self, who: &str, e: &Envelope) -> bool {
        self.key(who) == Some(e.from.as_str())
            && e.valid()
            && e.keys
                .keys()
                .all(|k| k == &self.host_key || self.devices.iter().any(|d| &d.key == k))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn join(
        &mut self,
        ip: Ipv4Addr,
        pin: &str,
        device: &str,
        device_hint: &str,
        nickname: &str,
        desktop: bool,
        key: &str,
        file_limit: u64,
    ) -> Result<Value, &'static str> {
        if self.devices.len() + self.pending.len() >= CAP {
            return Err("3 个接入名额已满");
        }
        while self
            .attempts
            .front()
            .is_some_and(|t| t.elapsed().as_secs() >= 60)
        {
            self.attempts.pop_front();
        }
        if self.attempts.len() >= 8 {
            return Err("尝试过多，请稍后再试");
        }
        self.attempts.push_back(Instant::now());
        if self.pin.as_deref() != Some(pin) {
            return Err("配对码不正确或已过期");
        }
        if seal::parse(key).is_err() {
            return Err("需要支持加密的新版近传，请升级或刷新页面");
        }
        if self.host_key == key
            || self
                .devices
                .iter()
                .chain(&self.pending)
                .any(|d| d.key == key)
            || self.items.iter().any(|i| i.seal.keys.contains_key(key))
            || self.parts.values().any(|p| p.seal.keys.contains_key(key))
        {
            return Err("设备密钥已使用，请重新配对");
        }
        let kind = match device {
            "iPhone" | "iPad" | "Windows" | "Mac" | "Linux" => device,
            "AndroidTablet" => "安卓平板",
            "Android" => "安卓手机",
            _ => "设备",
        };
        self.serial += 1;
        let nickname = names::label(nickname);
        let fallback = format!("{kind} {:02}", self.serial);
        let model = if desktop {
            None
        } else {
            names::model(device_hint)
        };
        let name = self.unique(nickname.or(model).unwrap_or(&fallback), "");
        let computer = device_hint.trim();
        let network_name = (desktop
            && nickname.is_none()
            && matches!(kind, "Mac" | "Windows" | "Linux")
            && clean(computer, 255)
            && !matches!(computer, "主机" | "我")
            && computer.parse::<Ipv4Addr>().is_err())
        .then(|| self.unique(computer, ""));
        let mut check = code();
        while self.pending.iter().any(|d| d.code == check) {
            check = code()
        }
        let token = secret();
        let reply = json!({"token":token,"code":check,"seal":1,"proof":desktop});
        self.pending.push(Device {
            certificate: None,
            file_limit: file_limit.clamp(LEGACY_LIMIT, LIMIT),
            key: key.to_owned(),
            id: secret(),
            token,
            code: check,
            ip,
            name,
            kind: kind.to_owned(),
            desktop,
            custom: nickname.is_some(),
            network_name,
            end: after(60),
            cancel: self.session.as_ref().unwrap().cancel.child_token(),
        });
        Ok(reply)
    }
    pub fn prove(
        &mut self,
        ip: Ipv4Addr,
        token: &str,
        proof: &crate::trust::Proof,
    ) -> Result<(), &'static str> {
        let d = self
            .pending
            .iter_mut()
            .find(|d| {
                d.desktop
                    && d.ip == ip
                    && d.token == token
                    && d.certificate.is_none()
                    && d.end > Instant::now()
            })
            .ok_or("电脑验证申请已失效")?;
        let host = digest(&self.session.as_ref().ok_or("共享已结束")?.root);
        let fingerprint = proof
            .verify(&host, token, &d.key)
            .map_err(|_| "电脑证书验证失败")?;
        d.certificate = Some(
            self.trust
                .check(ip, fingerprint)
                .map_err(|_| "无法读取已记住的电脑证书")?,
        );
        Ok(())
    }
    pub fn cancel_request(&mut self, token: &str, ip: Ipv4Addr) -> bool {
        if let Some(index) = self
            .pending
            .iter()
            .position(|d| d.token == token && d.ip == ip)
        {
            self.pending.remove(index).cancel.cancel();
            return true;
        }
        false
    }
    pub fn waiting(&self, token: &str, ip: Ipv4Addr) -> Option<Value> {
        self.pending
            .iter()
            .find(|d| d.token == token && d.ip == ip)
            .map(|d| json!({"waiting":true,"name":d.name,"code":d.code}))
    }
    pub fn touch(&mut self) {
        if !self.devices.is_empty() {
            self.expiry = after(1800)
        }
    }
    pub fn action(
        &mut self,
        who: &str,
        op: &str,
        id: &str,
        label: &str,
        generation: &str,
    ) -> Result<(), &'static str> {
        let host = who == "host";
        match op {
            "collapse" if host && self.pin.is_some() && self.generation == generation => {
                self.collapsed = true;
            }
            "allow" | "reverify" | "reject" if host && (self.pin.is_some() || self.collapsed) => {
                let index = self
                    .pending
                    .iter()
                    .position(|d| d.id == id)
                    .ok_or("申请已失效")?;
                let pending = &self.pending[index];
                if op != "reject" {
                    if pending.end <= Instant::now() || self.devices.len() >= CAP {
                        return Err("申请已失效");
                    }
                    if pending.desktop {
                        let check = pending.certificate.as_ref().ok_or("电脑尚未通过证书验证")?;
                        if check.changed() != (op == "reverify") {
                            return Err("证书已变化，请重新核对");
                        }
                        self.trust
                            .commit(check)
                            .map_err(|_| "无法保存或证书记录已变化，请重新配对")?;
                    } else if op == "reverify" {
                        return Err("网页没有电脑证书");
                    }
                }
                let d = self.pending.remove(index);
                if op != "reject" {
                    self.devices.push(d);
                    self.touch();
                    if self.devices.len() == CAP {
                        self.pin = None
                    }
                    self.record("主机允许连接")
                } else {
                    self.rotate_invitation();
                    self.record("主机拒绝连接")
                }
            }
            "invite" | "pause" if host && (1..CAP).contains(&self.devices.len()) => {
                self.collapsed = false;
                if op == "pause" {
                    self.pin = None;
                    self.pending.clear()
                } else if self.pin.is_none() {
                    self.open()
                }
            }
            "mark" if host && self.pin.is_some() && self.generation == generation => {
                self.mark = Some(Instant::now());
                self.record("手动标记扫码开始")
            }
            "renew"
                if host
                    && !self.collapsed
                    && self.pin.as_deref() == Some(id)
                    && self.generation == generation
                    && self.devices.is_empty() =>
            {
                self.invite = after(300)
            }
            "kick" | "leave" if (op == "kick") == host => {
                let target = if host { id } else { who };
                let index = self
                    .devices
                    .iter()
                    .position(|d| d.id == target)
                    .ok_or("已断开")?;
                let gone = self.devices.remove(index);
                gone.cancel.cancel();
                let removed = gone.key;
                self.items.retain(|i| i.owner != target);
                self.parts
                    .retain(|sender, p| sender != target && !p.seal.keys.contains_key(&removed));
                if self.devices.is_empty() {
                    let old = self.session.take();
                    self.clear();
                    self.record("局域网监听结束");
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        drop(old);
                    });
                } else if self.devices.len() == CAP - 1 {
                    self.rotate_invitation()
                }
            }
            "rename" => {
                let target = if host { id } else { who };
                let name = label.trim();
                if names::label(name).is_none() || self.taken(name, target) {
                    return Err("设备名无效或重复");
                }
                let device = self
                    .devices
                    .iter_mut()
                    .find(|d| d.id == target)
                    .ok_or("已断开")?;
                device.name = name.to_string();
                device.custom = true;
                device.network_name = None;
            }
            "remove" => {
                let i = self
                    .items
                    .iter()
                    .position(|i| i.id == id && i.owner == who)
                    .ok_or("无法撤回")?;
                self.items.remove(i);
            }
            _ => return Err("操作不可用"),
        }
        Ok(())
    }
    pub fn has_capacity(&self, size: u64) -> bool {
        let held = self.parts.values().map(|p| p.size).sum::<u64>();
        self.items.len() + self.parts.len() < 100
            && self.items.iter().map(|i| i.size).sum::<u64>() + held + size <= 2 * LIMIT
    }
    pub fn required_space(&self, size: u64) -> u64 {
        seal::wire_size(size)
            + self
                .parts
                .values()
                .map(|p| seal::wire_size(p.size - p.offset))
                .sum::<u64>()
    }
    pub fn requests(&self) -> Vec<Value> {
        self.pending
            .iter()
            .filter(|d| d.end > Instant::now() && (!d.desktop || d.certificate.is_some()))
            .map(|d| {
                let cert=d.certificate.as_ref();
                json!({"id": d.id,"name":d.display(true),"kind":d.kind,"ip":d.ip,"code":d.code,
                    "certificate":cert.map(|c|c.short()),"known":cert.is_some_and(|c|c.known()),
                    "changed":cert.is_some_and(|c|c.changed()),"previous":cert.and_then(|c|c.previous.as_deref()).map(|v|&v[..12])})
            })
            .collect()
    }
    pub fn state(&self, who: &str) -> Value {
        let host = who == "host";
        let s = self.session.as_ref().filter(|_| host);
        let enrollment = s.and_then(|s| s.setup.as_ref());
        let sharing = s.filter(|s| s.setup.is_none());
        let name = |owner: &str| {
            self.devices
                .iter()
                .find(|d| d.id == owner)
                .map_or("主机", |d| d.display(host))
        };
        let devices: Vec<_> = self
            .devices
            .iter()
            .map(|d| {
                json!({"fileLimit":d.file_limit,"key":d.key,"id":host.then_some(&d.id),"mine":who==d.id,
            "name":d.display(host),"kind":d.kind,"ip":(host||who==d.id).then_some(d.ip)})
            })
            .collect();
        let requests = host.then(|| self.requests());
        let items: Vec<_> = self
            .items
            .iter()
            .filter(|i| self.addressed(who, &i.seal))
            .map(|i| {
                json!({"seal":i.seal,"id":i.id,"size":i.size,
            "sender":name(&i.owner),"mine":i.owner==who})
            })
            .collect();
        let incoming: Vec<_> = self
            .parts
            .iter()
            .filter(|(id, p)| id.as_str() != who && self.addressed(who, &p.seal))
            .map(|(id, p)| {
                let seconds = p.started.elapsed().as_secs_f64().max(0.001);
                json!({"seal":p.seal,"sender":name(id),"bytes":p.offset,"total":p.size,
                "speed":if p.updated.elapsed().as_secs()>5{0.0}else{p.offset as f64/seconds}})
            })
            .collect();
        // Only the requesting device needs to distinguish a chosen alias from
        // the generated platform label. Never return a guest's private name here.
        let self_custom = self.devices.iter().any(|d| d.id == who && d.custom);
        json!({"fileLimit":LIMIT,"selfCustom":self_custom,"seal":1,"hostKey":self.host_key,"ownKey":self.key(who),"partSize":PART,"incoming":incoming,"connected":!devices.is_empty(),"capacity":CAP,"self":name(who),"devices":devices,"items":items,
            "generation":self.generation,"inviteCollapsed":host && self.collapsed,"pin":host.then_some(&self.pin),"requests":requests,
            "recent":host.then_some(&self.recent),"logPath":(host&&!self.log_failed).then_some(&self.log),
            "inviteSeconds":left(self.invite),"seconds":left(self.expiry),"setupSeconds":left(self.invite),
            "enrollment":enrollment,"address":sharing.map(|s|&s.address),"fingerprint":sharing.map(|s|&s.fingerprint),
            "rootFingerprint":sharing.map(|s|digest(&s.root))})
    }
}
pub(crate) fn clean(name: &str, max: usize) -> bool {
    !name.is_empty()&&name.chars().count()<=max&&!name.chars().any(|c|c.is_control()||matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{feff}'))
}
pub fn filename(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    clean(name, 240)
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.ends_with(['.', ' '])
        && !matches!(base.as_str(), "COM" | "LPT")
        && !matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn test_room() -> Room {
        let mut room = Room::new(true);
        room.log_failed = true;
        room.session = Some(Session {
            net: crate::lan::networks(true).remove(0),
            address: String::new(),
            port: 0,
            root: vec![],
            fingerprint: String::new(),
            setup: None,
            cancel: CancellationToken::new(),
        });
        room.open();
        room
    }
    #[test]
    fn desktop_proof_required_and_rotation_must_be_confirmed() {
        let mut r = test_room();
        let ip = Ipv4Addr::new(192, 168, 50, 9);
        let first = crate::identity::temporary().unwrap();
        let other = crate::identity::temporary().unwrap();
        let apply = |room: &mut Room, id: &crate::identity::Identity| {
            let pin = room.pin.clone().unwrap();
            let key = seal::public(&seal::generate());
            let response = room
                .join(ip, &pin, "Mac", "office", "", true, &key, LIMIT)
                .unwrap();
            let token = response["token"].as_str().unwrap();
            let request = room.pending.last().unwrap().id.clone();
            assert!(room.requests().is_empty());
            assert!(room.action("host", "allow", &request, "", "").is_err());
            let proof = crate::trust::Proof::sign(
                id,
                &digest(&room.session.as_ref().unwrap().root),
                token,
                &key,
            )
            .unwrap();
            room.prove(ip, token, &proof).unwrap();
            assert!(room.prove(ip, token, &proof).is_err());
            request
        };
        let req = apply(&mut r, &first);
        assert_eq!(r.requests()[0]["known"], false);
        r.action("host", "reject", &req, "", "").unwrap();
        let req = apply(&mut r, &first);
        assert_eq!(r.requests()[0]["known"], false);
        r.action("host", "allow", &req, "", "").unwrap();
        let req = apply(&mut r, &first);
        assert_eq!(r.requests()[0]["known"], true);
        r.action("host", "reject", &req, "", "").unwrap();
        let req = apply(&mut r, &other);
        assert_eq!(r.requests()[0]["changed"], true);
        assert!(r.action("host", "allow", &req, "", "").is_err());
        assert!(r.trust.check(ip, digest(&first.root)).unwrap().known());
        r.action("host", "reverify", &req, "", "").unwrap();
        assert!(r.trust.check(ip, digest(&other.root)).unwrap().known());
    }
    #[test]
    fn display_priority_privacy_and_stale_results() {
        let mut room = test_room();
        let ip = Ipv4Addr::LOCALHOST;
        let connect = |r: &mut Room, model: &str, nickname: &str| {
            let pin = r.pin.clone().unwrap();
            r.join(
                ip,
                &pin,
                "Android",
                model,
                nickname,
                false,
                &seal::public(&seal::generate()),
                LEGACY_LIMIT,
            )
            .unwrap();
            let id = r.pending.last().unwrap().id.clone();
            assert!(r.lookup_ip(&id).is_none());
            r.action("host", "allow", &id, "", "").unwrap();
            id
        };
        let a = connect(&mut room, "Pixel 8", "");
        let b = connect(&mut room, "Pixel 8", "");
        let c = connect(&mut room, "Pixel 9", "小宋的手机");
        assert_eq!(room.devices[0].name, "Pixel 8");
        assert_eq!(room.devices[1].name, "Pixel 8 02");
        assert_eq!(room.lookup_ip(&a), Some(ip));
        assert_eq!(room.lookup_ip(&c), None);
        room.set_network_name(&c, "ignored");
        room.set_network_name(&a, "Song-Phone");
        assert_eq!(room.state("host")["devices"][0]["name"], "Song-Phone");
        assert_eq!(room.state(&b)["devices"][0]["name"], "Pixel 8");
        assert_eq!(room.state(&c)["self"], "小宋的手机");
        assert!(room.action("host", "rename", &b, "song-phone", "").is_err());
        room.action("host", "rename", &a, "工作手机", "").unwrap();
        room.set_network_name(&a, "late");
        assert_eq!(room.state("host")["devices"][0]["name"], "工作手机");
        room.action("host", "kick", &a, "", "").unwrap();
        let d = connect(&mut room, "K", "主机");
        room.set_network_name(&a, "stale");
        assert_eq!(room.state(&d)["self"], "安卓手机 04");
    }
    #[test]
    fn file_limits_follow_only_the_selected_recipients_and_host() {
        let large = String::from("new");
        let old = String::from("old");
        let mut state =
            json!({"connected":true,"devices":[{"key":"new","fileLimit":LIMIT},{"key":"old"}]});
        assert_eq!(
            send_limit(&state, std::slice::from_ref(&large)),
            LEGACY_LIMIT
        );
        state["fileLimit"] = json!(LIMIT);
        assert_eq!(send_limit(&state, std::slice::from_ref(&large)), LIMIT);
        assert_eq!(send_limit(&state, &[large, old]), LEGACY_LIMIT);
        let room = Room::new(true);
        assert_eq!(LIMIT, 16_u64 << 30);
        assert!(room.has_capacity(32_u64 << 30));
        assert!(!room.has_capacity((32_u64 << 30) + 1));
        assert_eq!(room.required_space(LIMIT), LIMIT + 4096 * seal::TAG);
    }
    #[test]
    fn safe_filenames() {
        for path in [
            "..",
            "a/b",
            "..\\file",
            "CON.txt",
            "lpt1",
            "foo:bar",
            "a\u{202e}b",
        ] {
            assert!(!super::filename(path))
        }
        assert!(super::filename("测试 🐟.txt"))
    }
}
