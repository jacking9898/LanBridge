mod transfer;
mod updates;
use crate::{
    attachments::{self, Import, Input, Source},
    picker::Picker,
    theme::*,
};
use crate::{
    client::{self, Command, Update},
    lan::{self, Offer, Peer},
    server::Server,
};
use eframe::egui::{Frame, *};
use serde_json::Value;
use std::path::PathBuf;
use std::{
    sync::{Arc, mpsc::Receiver},
    time::{Duration, Instant},
};
struct Queued {
    source: Source,
    len: u64,
    preview: Option<TextureHandle>,
}
#[derive(Default)]
struct Draft {
    queue: Vec<Queued>,
    picker: Option<Picker>,
    folder: Option<PathBuf>,
    loading: Option<Receiver<anyhow::Result<Import>>>,
    text: bool,
    sending: Option<String>,
    batch: Vec<String>,
    paste_seen: bool,
}
pub struct App {
    url: String,
    views: Vec<Workspace>,
    selected: usize,
    updates: updates::Updates,
}
struct Workspace {
    targets: Vec<String>,
    server: Server,
    generation: String,
    pending_join: Option<(Peer, String, crate::trust::Check)>,
    state: Value,
    remote: Option<std::net::SocketAddr>,
    networks: Vec<lan::Network>,
    nic: usize,
    pairing: Option<crate::pairing::Pairing>,
    tx: client::Commands,
    rx: Receiver<Update>,
    transfer: Option<(client::Progress, Instant)>,
    busy: bool,
    unlocking: bool,
    address_input: Option<String>,
    draft: Draft,
    message: String,
    notice: Option<(String, Instant)>,
    qr: Option<(String, qrcode::QrCode)>,
    rename: Option<(String, String)>,
    confirm: Option<(&'static str, Command)>,
}
fn font(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let candidates = if cfg!(windows) {
        vec![
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\simhei.ttf",
            r"C:\Windows\Fonts\Deng.ttf",
        ]
    } else {
        vec![
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ]
    };
    if let Some(data) = candidates.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts
            .font_data
            .insert("Chinese".into(), Arc::new(FontData::from_owned(data)));
        for names in fonts.families.values_mut() {
            names.push("Chinese".into())
        }
    }
    ctx.set_fonts(fonts);
    style(ctx);
}
fn items(s: &Value) -> &[Value] {
    s.as_array().map_or(&[], Vec::as_slice)
}
fn value(s: &Value) -> &str {
    s.as_str().unwrap_or("")
}
// Use the name already read on this desktop. The shared alias remains the
// only editable value, so opening the rename dialog cannot publish this name.
fn local_display<'a>(computer: Option<&'a str>, state: &'a Value) -> &'a str {
    let alias = value(&state["self"]);
    let custom = state["selfCustom"].as_bool().unwrap_or_else(|| {
        // alpha.12 hosts only return the alias. Recognize their default labels.
        let kind = if cfg!(windows) { "Windows " } else { "Mac " };
        !alias.is_empty()
            && !alias
                .strip_prefix(kind)
                .is_some_and(|n| n.len() >= 2 && n.bytes().all(|b| b.is_ascii_digit()))
    });
    if custom && !alias.is_empty() {
        alias
    } else {
        computer.unwrap_or(alias)
    }
}

fn local_tab(computer: Option<&str>, count: usize) -> String {
    let Some(name) = computer else {
        return format!("本机 · {count} 台");
    };
    format!("本机 · {} · {count} 台", tab_name(name))
}

fn tab_name(name: &str) -> String {
    let mut short: String = name.chars().take(18).collect();
    if short.len() < name.len() {
        short.push('…');
    }
    short
}

fn remote_tab(ip: std::net::IpAddr, host: Option<&str>) -> String {
    match host.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{} · {ip}", tab_name(name)),
        None => ip.to_string(),
    }
}

pub fn size(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if v < 1024. {
            return format!("{v:.1} {unit}");
        }
        v /= 1024.;
    }
    format!("{n} B")
}
impl App {
    pub fn new(ctx: &Context, server: Server, origin: String) -> Self {
        font(ctx);
        let _ = server.desktop.set(ctx.clone());
        let url = format!("{origin}/#{}", server.admin);
        let target = client::Target::Local {
            origin,
            token: server.admin.clone(),
        };
        Self {
            url,
            views: vec![Workspace::new(server, target)],
            selected: 0,
            updates: Default::default(),
        }
    }
    #[cfg(test)]
    fn join(&mut self, peer: Peer, pin: String) {
        let check = self.views[0]
            .server
            .room
            .lock()
            .unwrap()
            .trust
            .peer(&peer)
            .unwrap();
        self.join_checked(peer, pin, check)
    }
    fn join_checked(&mut self, peer: Peer, pin: String, check: crate::trust::Check) {
        if let Some(i) = self.views.iter().position(|v| v.remote == Some(peer.addr)) {
            self.selected = i;
            return;
        }
        let server = self.views[0].server.clone();

        self.views.push(Workspace::new(
            server,
            client::Target::Remote(peer, pin, check),
        ));
        self.selected = self.views.len() - 1;
    }
    fn poll(&mut self, ctx: &Context) {
        for i in (0..self.views.len()).rev() {
            if let Some(reason) = self.views[i].poll(ctx) {
                if i > 0 {
                    self.views.remove(i);
                    if i == self.selected {
                        self.selected = 0;
                    } else if i < self.selected {
                        self.selected -= 1;
                    }
                }
                self.views[self.selected].tell(reason);
            }
        }
    }
}
impl Workspace {
    fn new(server: Server, target: client::Target) -> Self {
        let remote = match &target {
            client::Target::Local { .. } => None,
            client::Target::Remote(peer, ..) => Some(peer.addr),
        };
        let (tx, rx) = client::worker(target, server.clone());
        let networks = if remote.is_none() {
            lan::networks(server.test)
        } else {
            Vec::new()
        };
        Self {
            server,
            tx,
            rx,
            networks,
            state: Value::Null,
            remote,
            generation: String::new(),
            targets: vec![],
            pending_join: None,
            pairing: None,
            transfer: None,
            busy: false,
            unlocking: false,
            address_input: None,
            draft: Draft::default(),
            nic: 0,
            message: String::new(),
            notice: None,
            qr: None,
            rename: None,
            confirm: None,
        }
    }
    fn tell(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()))
    }
    fn send(&mut self, cmd: Command) {
        if !self.busy {
            self.transfer = None;
            self.unlocking = cfg!(target_os = "macos")
                && matches!(
                    &cmd,
                    Command::Act("on" | "trust" | "certificate" | "expand", _)
                );
            let targets = if self.draft.sending.is_some() {
                &self.draft.batch
            } else {
                &self.targets
            };
            self.busy = self
                .tx
                .send((cmd, self.generation.clone(), targets.clone()))
                .is_ok();
            self.notice = None
        }
    }
    fn act(&mut self, op: &'static str, arg: &str) {
        self.send(Command::Act(op, arg.into()))
    }
    fn qr(&mut self, ui: &mut Ui, data: String, side: f32) {
        if self.qr.as_ref().is_none_or(|q| q.0 != data) {
            self.qr = qrcode::QrCode::new(data.as_bytes())
                .ok()
                .map(|code| (data, code));
        }
        let Some((_, code)) = &self.qr else { return };
        let n = code.width();
        let k = (side / (n + 8) as f32).floor().max(1.);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(k * (n + 8) as f32), Sense::hover());
        ui.painter().rect_filled(rect, 0., Color32::WHITE);
        for x in 0..n {
            for y in 0..n {
                if code[(x, y)] == qrcode::Color::Dark {
                    let pos = rect.min + vec2((x + 4) as f32, (y + 4) as f32) * k;
                    ui.painter().rect_filled(
                        Rect::from_min_size(pos, Vec2::splat(k)),
                        0.,
                        Color32::from_rgb(7, 18, 40),
                    );
                }
            }
        }
    }

    fn local_identity(&mut self, ui: &mut Ui, s: &Value) {
        let alias = s["self"].as_str().filter(|_| self.remote.is_some());
        let name = if alias.is_some() {
            local_display(self.server.host_name.as_deref(), s)
        } else {
            self.server.host_name.as_deref().unwrap_or("")
        };
        if name.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            hint(ui, "本机");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(alias) = alias
                    && ui
                        .link("改名")
                        .on_hover_text("修改此共享区内的昵称")
                        .clicked()
                {
                    ui.memory_mut(|m| m.request_focus(Id::new("device-name")));
                    self.rename = Some((String::new(), alias.to_owned()));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(RichText::new(name).strong()).truncate())
                        .on_hover_text(name);
                });
            });
        });
    }
    fn idle(&mut self, ui: &mut Ui, s: &Value) {
        ui.horizontal(|ui| {
            icon(ui, Icon::Network, ICE);
            title(ui, "本机网络");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Icon::Refresh, "刷新网卡") {
                    self.networks = lan::networks(self.server.test);
                    self.nic = 0
                }
            });
        });
        self.local_identity(ui, s);
        ui.add_space(3.);
        if self.networks.is_empty() {
            hint(ui, "未找到局域网。连接 Wi-Fi 或网线后刷新。");
        } else {
            let labels: Vec<_> = self
                .networks
                .iter()
                .map(|n| format!("{}  ·  {}", n.ip, n.name))
                .collect();
            let label = &labels[self.nic];
            ComboBox::from_id_salt("network")
                .selected_text(RichText::new(label).size(14.))
                .width(ui.available_width())
                .truncate()
                .show_ui(ui, |ui| {
                    for (i, name) in labels.iter().enumerate() {
                        ui.selectable_value(&mut self.nic, i, name);
                    }
                });
            let ip = self.networks[self.nic].ip.to_string();
            ui.add_space(2.);
            if button(ui, Icon::Nodes, "开启配对", true, ui.available_width()).clicked() {
                self.act("on", &ip)
            }
            if button(ui, Icon::Phone, "首次连接手机", false, ui.available_width())
                .on_hover_text("显示手机证书设置二维码")
                .clicked()
            {
                self.act("certificate", &ip)
            }
        }
    }
    fn nearby(&mut self, ui: &mut Ui, s: &Value, tabs: &[Option<std::net::SocketAddr>]) {
        ui.separator();
        let mut enabled = self.server.known.lock().unwrap().enabled();
        ui.horizontal(|ui| {
            if ui.available_width() >= 250. {
                icon(ui, Icon::Screen, ICE);
            }
            title(ui, "附近的电脑");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if discovery_switch(ui, &mut enabled)
                    .on_hover_text(
                        "广播本机、发现附近电脑并定期查询已记住的 IP。关闭不影响现有连接。",
                    )
                    .changed()
                {
                    let changed = self.server.known.lock().unwrap().set_enabled(enabled);
                    if changed.is_err() {
                        enabled = !enabled;
                        self.tell("自动发现设置保存失败，状态未改变");
                    } else if !enabled {
                        *self.server.nearby.lock().unwrap() = lan::Nearby::default();
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(8., 12.), Sense::hover());
            ui.painter()
                .circle_filled(r.center(), 3.5, if enabled { MINT } else { MUTED });
            hint(
                ui,
                if enabled {
                    "自动查找中"
                } else {
                    "已停止广播"
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.link("按地址连接").clicked() {
                    self.address_input = Some(String::new());
                    ui.memory_mut(|m| m.request_focus(Id::new("manual-address")));
                }
            });
        });
        let (mut peers, failed) = if enabled {
            let n = self.server.nearby.lock().unwrap();
            (n.peers.clone(), n.failed)
        } else {
            (vec![], false)
        };
        let (saved, unavailable, error) = {
            let book = self.server.known.lock().unwrap();
            (book.entries.clone(), book.unavailable, book.error)
        };
        let udp = peers.iter().map(|p| p.ip).collect::<Vec<_>>();
        for (ip, entry) in &saved {
            if !udp.contains(ip)
                && let Some(pc) = &entry.computer
            {
                peers.push(pc.clone());
            }
        }
        peers.sort_by_key(|p| !saved.contains_key(&p.ip));
        if unavailable {
            hint(ui, "部分网卡无法接收地址查询，请检查 TCP 47938。");
        }
        if error {
            hint(ui, "已记住的电脑读取或保存失败。");
        }
        if !enabled {
            hint(ui, "仍可扫码或手动查找，现有连接不受影响。");
        } else if failed {
            hint(ui, "发现服务异常，请检查网络权限或重复运行的近传。");
        } else if peers.is_empty() && saved.is_empty() {
            if self.remote.is_none()
                && s["address"].is_null()
                && s["inviteCollapsed"] != true
                && s["enrollment"].is_null()
            {
                radar(ui);
            }
            hint(ui, "正在搜索… 在同一局域网的电脑上打开近传。");
        }
        for (ip, entry) in &saved {
            if !peers.iter().any(|p| p.ip == *ip) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(mono(ip.to_string()).size(13.));
                    if entry.checked {
                        hint(ui, "未发现");
                    } else if enabled || entry.checking {
                        hint(ui, "查找中…");
                    }
                    if !enabled && !entry.checking && ui.link("查找").clicked() {
                        self.query_once(*ip);
                    }
                    if ui.link("忘记").clicked() {
                        self.forget(*ip);
                    }
                });
            }
        }
        for device in peers {
            let requested = device.requested()
                && self.remote.is_none()
                && s["address"].is_null()
                && s["inviteCollapsed"] != true
                && s["enrollment"].is_null();
            let open = tabs.iter().flatten().any(|addr| addr.ip() == device.ip);
            let notified = device.notified();
            let name = format!("{}  ·  {}", device.platform, device.ip);
            ui.push_id(device.ip, |ui| {
                Frame::new()
                    .fill(RAISED)
                    .inner_margin(9.)
                    .corner_radius(9.)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(name).size(14.));
                            if open {
                                ui.colored_label(MINT, "已打开");
                            } else if tabs.len() > crate::room::CAP {
                                hint(ui, "远程共享已满");
                            } else {
                                match device.offer {
                                    Offer::Ready(peer) => {
                                        if ui.link("连接").clicked() {
                                            let check =
                                                self.server.room.lock().unwrap().trust.peer(&peer);
                                            match check {
                                                Ok(check) => {
                                                    self.pairing = Some(
                                                        crate::pairing::Pairing::new(peer, check),
                                                    )
                                                }
                                                Err(_) => {
                                                    self.tell("无法读取电脑证书记录，已停止配对")
                                                }
                                            }
                                        }
                                    }
                                    Offer::Idle if !udp.contains(&device.ip) => {
                                        hint(ui, "请对方开启配对")
                                    }
                                    Offer::Idle if notified => hint(ui, "已提醒"),
                                    Offer::Idle => {
                                        if ui
                                            .link("提醒配对")
                                            .on_hover_text("请对方开启配对，不会自动共享文件")
                                            .clicked()
                                        {
                                            let result = self
                                                .server
                                                .nearby
                                                .lock()
                                                .unwrap()
                                                .notify(device.ip);
                                            if result.is_err() {
                                                self.tell("提醒未发出，请让对方开启配对");
                                            }
                                        }
                                    }
                                    Offer::Busy => hint(ui, "暂不接入"),
                                }
                            }
                        });
                        if saved.contains_key(&device.ip) {
                            ui.horizontal(|ui| {
                                hint(ui, "已记住");
                                if !enabled && ui.link("重新查找").clicked() {
                                    self.query_once(device.ip);
                                }
                                if ui.link("忘记").clicked() {
                                    self.forget(device.ip);
                                }
                            });
                        }
                        if requested {
                            hint(ui, "对方希望你开启配对");
                            if ui.button("开启本机配对").clicked() {
                                let net = lan::networks(self.server.test)
                                    .into_iter()
                                    .find(|n| n.accepts(device.ip));
                                if let Some(net) = net {
                                    self.act("on", &net.ip.to_string());
                                } else {
                                    self.tell("网卡已变化，请刷新后重试");
                                }
                            }
                        }
                    });
            });
        }
    }
    fn connection(&mut self, ui: &mut Ui, s: &Value, has_tabs: bool) {
        if let Some(addr) = &self.remote {
            title(
                ui,
                if s["waiting"] == true {
                    "等待主机确认"
                } else {
                    "已连接主机"
                },
            );
            if let Some(name) = s["hostName"].as_str() {
                ui.add(Label::new(RichText::new(name).strong()).truncate())
                    .on_hover_text(name);
            }
            ui.label(mono(format!("主机 IP  {}", addr.ip())));
            if s["waiting"] == true {
                hint(ui, "请与主机核对数字和本机指纹");
                ui.label(mono(format!("本机指纹  {}", value(&s["localCertificate"]))));
                ui.label(mono(value(&s["code"])).size(30.));
            }
            self.local_identity(ui, s);
            if action(ui, "断开本机", false) {
                self.confirm = Some(("断开并撤回本机发送的内容？", Command::Leave))
            }
            return;
        }
        let ca = &s["enrollment"];
        if ca.is_object() {
            title(ui, "首次连接手机");
            hint(ui, "扫码打开设置页，安装前核对完整指纹");
            ui.vertical_centered(|ui| self.qr(ui, value(&ca["url"]).into(), 182.));
            ui.label(mono(value(&ca["url"])));
            ui.label(value(&ca["name"]));
            hint(ui, format!("SHA-256  {}", value(&ca["fingerprint"])));
            let seconds = s["setupSeconds"].as_u64().unwrap_or_default();
            hint(
                ui,
                format!(
                    "设置页 {:02}:{:02} 后关闭  {}",
                    seconds / 60,
                    seconds % 60,
                    value(&ca["response"])
                ),
            );
            if button(
                ui,
                Icon::Check,
                "已信任，开启配对",
                true,
                ui.available_width(),
            )
            .clicked()
            {
                self.act("trust", value(&ca["ip"]))
            }
            if ui.link("取消设置").clicked() {
                self.act("off", "")
            }
            return;
        }
        let collapsed = s["inviteCollapsed"] == true;
        if s["address"].is_null() && !collapsed {
            self.idle(ui, s);
            return;
        }
        if !has_tabs {
            self.local_identity(ui, s);
        }
        let connected = s["connected"] == true;
        let full = items(&s["devices"]).len() >= crate::room::CAP;
        if connected {
            ui.spacing_mut().item_spacing.y = 5.;
        }
        if !full && (!connected && s["pin"].is_string() || collapsed) {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if connected || collapsed {
                        "配对邀请"
                    } else {
                        "等待设备连接"
                    })
                    .size(16.)
                    .strong(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.link(if collapsed { "展开" } else { "收起" }).clicked() {
                        self.act(if collapsed { "expand" } else { "collapse" }, "");
                    }
                });
            });
        }
        if collapsed && !full {
            self.qr = None;
            if s["pin"].is_null() {
                hint(ui, "邀请已失效，展开时重新生成");
            } else if connected {
                if ui.link("暂停配对").clicked() {
                    self.act("pause", "")
                }
            } else {
                hint(ui, "当前配对码到期前仍可使用");
            }
        } else if let Some(pin) = s["pin"].as_str().filter(|_| !full) {
            let address = value(&s["address"]);
            let data = format!("{address}/#{pin}");
            let code = format!("{} {}", &pin[..3], &pin[3..]);
            if connected {
                let side = (ui.available_width() - 105.).clamp(110., 153.);
                ui.horizontal(|ui| {
                    self.qr(ui, data, side);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().interact_size.y = 22.;
                            hint(ui, "配对码");
                            if ui.link("收起").clicked() {
                                self.act("collapse", "");
                            }
                        });
                        ui.label(mono(code).size(20.).strong());
                        if ui.link("复制地址").clicked() {
                            ui.ctx().copy_text(address.to_owned());
                            self.tell("已复制连接地址");
                        }
                        if ui.link("暂停配对").clicked() {
                            self.act("pause", "")
                        }
                    });
                });
            } else {
                hint(ui, "手机扫码，电脑输入下方配对码");
                ui.vertical_centered(|ui| {
                    self.qr(ui, data, 182.);
                    ui.label(mono(code).size(30.));
                    let t = s["inviteSeconds"].as_u64().unwrap_or(0);
                    hint(ui, format!("配对码 {:02}:{:02} 后过期", t / 60, t % 60));
                });
            }
            if ui
                .link(mono(address).size(12.))
                .on_hover_text("复制连接地址")
                .clicked()
            {
                ui.ctx().copy_text(address.to_owned());
                self.tell("已复制连接地址");
            }
            hint(
                ui,
                format!(
                    "电脑核对指纹  {}",
                    value(&s["rootFingerprint"]).get(..12).unwrap_or("")
                ),
            );
            ui.separator();
        } else {
            self.qr = None;
            if full {
                hint(ui, "名额已满，断开一台后可继续配对。");
            } else if connected
                && button(ui, Icon::Plus, "恢复配对", false, ui.available_width()).clicked()
            {
                self.act("invite", "")
            }
        }
        if connected {
            ui.horizontal(|ui| {
                icon(ui, Icon::Nodes, MINT);
                title(ui, "已连接设备");
                tag(ui, &format!("{} / 3", items(&s["devices"]).len()), MINT);
            });
            for device in items(&s["devices"]) {
                Frame::new()
                    .fill(RAISED)
                    .inner_margin(8)
                    .corner_radius(9.)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let name = value(&device["name"]);
                            icon(
                                ui,
                                if matches!(value(&device["kind"]), "Mac" | "Windows" | "Linux") {
                                    Icon::Screen
                                } else {
                                    Icon::Phone
                                },
                                ICE,
                            );
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width() - 48.);
                                ui.spacing_mut().item_spacing.y = 3.;
                                ui.add(Label::new(name).truncate()).on_hover_text(name);
                                ui.horizontal_wrapped(|ui| {
                                    hint(ui, value(&device["ip"]));
                                    if ui.link("改名").clicked() {
                                        ui.memory_mut(|m| m.request_focus(Id::new("device-name")));
                                        self.rename = Some((
                                            value(&device["id"]).to_owned(),
                                            name.to_owned(),
                                        ));
                                    }
                                });
                            });
                            if icon_button(ui, Icon::Close, "断开此设备") {
                                self.confirm = Some((
                                    "断开设备并撤回它发送的内容？",
                                    Command::Act("kick", value(&device["id"]).into()),
                                ))
                            }
                        });
                    });
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(RichText::new("结束共享").color(RED)).clicked() {
                self.confirm = Some((
                    "断开全部设备并清空共享区？",
                    Command::Act("off", String::new()),
                ))
            }
            if connected {
                ui.add(Label::new(RichText::new("闲置 30 分钟清空").color(MUTED).size(12.)).wrap())
                    .on_hover_text("30 分钟没有收发将清空共享区");
            }
        });
    }
    fn pick(&mut self) {
        self.draft.picker = Some(Picker::new(self.draft.folder.clone()))
    }
    fn import(&mut self, input: Input) {
        if self.draft.loading.is_some() || self.busy {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.draft.loading = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(attachments::prepare(input));
        });
    }
    fn paste(&mut self, ctx: &Context) {
        match attachments::clipboard() {
            Ok(Input::Text(t))
                if self.draft.text
                    && ctx.memory(|m| {
                        m.has_focus(Id::new(("composer", self.remote, &self.generation)))
                    }) =>
            {
                // Leave the original egui paste event to TextEdit.
                if t.len() > 16384 {
                    self.tell("文字不能超过 16 KiB");
                    ctx.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Paste(_))))
                }
            }
            Ok(input) => {
                ctx.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Paste(_))));
                self.import(input)
            }
            Err(e) => self.tell(e.to_string()),
        }
    }
    fn imported(&mut self, ctx: &Context, import: Import) {
        match import {
            Import::Text(s) => {
                if self.message.len() + s.len() > 16384 {
                    self.tell("文字不能超过 16 KiB");
                    return;
                }
                self.message.push_str(&s);
                self.draft.text = true
            }
            Import::Files(files) => {
                let sum = self
                    .draft
                    .queue
                    .iter()
                    .map(|f| f.source.bytes())
                    .sum::<u64>()
                    + files.iter().map(|f| f.source.bytes()).sum::<u64>();
                if sum > attachments::CLIP_BUDGET || self.draft.queue.len() + files.len() > 100 {
                    self.tell("待发送内容过多，请分批发送");
                    return;
                }
                for f in files {
                    if let Source::Path(p) = &f.source
                        && self
                            .draft
                            .queue
                            .iter()
                            .any(|q| matches!(&q.source,Source::Path(other) if p==other))
                    {
                        continue;
                    }
                    let preview = f
                        .thumb
                        .map(|img| ctx.load_texture("local-preview", img, TextureOptions::LINEAR));
                    self.draft.queue.push(Queued {
                        source: f.source,
                        len: f.len,
                        preview,
                    });
                }
                self.draft.text = false;
            }
        }
    }
    fn upload_next(&mut self) {
        if let (Some(generation), Some(f)) = (&self.draft.sending, self.draft.queue.first()) {
            self.send(Command::Upload(f.source.clone(), generation.clone()))
        } else {
            self.draft.sending = None
        }
    }
    fn composer(&mut self, ui: &mut Ui, s: &Value) {
        let recipients = items(&s["recipients"]);
        let loading = self.draft.loading.is_some();
        let queue = self.draft.queue.len();
        let limit = crate::room::send_limit(s, &self.targets);
        let oversized = self.draft.queue.iter().any(|f| f.len > limit);
        ui.horizontal(|ui| {
            for (text, name, g) in [(false, "文件", Icon::Folder), (true, "文字", Icon::Text)] {
                ui.horizontal(|ui| {
                    let selected = self.draft.text == text;
                    let button = button(ui, g, name, false, 98.);
                    if selected {
                        let r = button.rect;
                        ui.painter()
                            .rect_stroke(r, 8., Stroke::new(1.4, ICE), StrokeKind::Inside);
                    }
                    if button.clicked() {
                        self.draft.text = text;
                    }
                });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !recipients.is_empty() {
                    ui.menu_button(
                        RichText::new("核对设备密钥").size(13.).color(ICE),
                        |ui| {
                            ui.set_max_width(360.);
                            hint(ui, "与对方屏幕上的「本机」核对。不一致时请勿发送。");
                            let mut show = |name: &str, key: &str| {
                                let hash = crate::identity::digest(key.as_bytes());
                                let code = (0..6)
                                    .map(|n| &hash[4 * n..4 * n + 4])
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(name).size(13.));
                                    ui.label(mono(code).size(13.));
                                });
                            };
                            show("本机", value(&s["ownKey"]));
                            for d in recipients {
                                show(value(&d["name"]), value(&d["key"]));
                            }
                        },
                    );
                }
                if loading {
                    ui.spinner();
                } else {
                    hint(
                        ui,
                        if self.draft.text {
                            "最多 16 KiB".to_owned()
                        } else {
                            format!("单文件最大 {} GiB", limit >> 30)
                        },
                    );
                }
            });
        });
        if !recipients.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                hint(ui, "加密发送给");
                ui.add_enabled_ui(self.draft.sending.is_none(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for d in recipients {
                            let key = value(&d["key"]);
                            let label = value(&d["name"]);
                            let short = if label.chars().count() > 14 {
                                format!("{}…", label.chars().take(13).collect::<String>())
                            } else {
                                label.to_owned()
                            };
                            let selected = self.targets.iter().any(|k| k == key);
                            let button = Button::new(
                                RichText::new(if selected {
                                    format!("✓ {short}")
                                } else {
                                    short
                                })
                                .size(14.)
                                .color(if selected {
                                    MINT
                                } else {
                                    MUTED
                                }),
                            )
                            .selected(selected)
                            .corner_radius(9.)
                            .min_size(vec2(48., 32.))
                            .stroke(Stroke::new(1., if selected { MINT } else { LINE }));
                            if ui.add(button).on_hover_text(label).clicked() {
                                if selected {
                                    self.targets.retain(|k| k != key);
                                } else {
                                    self.targets.push(key.to_owned());
                                }
                            }
                        }
                        if recipients.len() > 1 && ui.link("全选").clicked() {
                            self.targets = recipients
                                .iter()
                                .map(|d| value(&d["key"]).to_owned())
                                .collect();
                        }
                    });
                });
            });
        }
        let active = s["connected"] == true && !self.targets.is_empty();
        ui.add_space(3.);
        if self.draft.text {
            let field = TextEdit::multiline(&mut self.message)
                .id(Id::new(("composer", self.remote, &self.generation)))
                .desired_rows(6)
                .desired_width(f32::INFINITY)
                .margin(Margin::same(12))
                .hint_text("输入或粘贴要发送的文字…");
            ui.add(field);
            ui.horizontal(|ui| {
                hint(ui, format!("{} / 16384 字节", self.message.len()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let enabled =
                        active && !self.message.trim().is_empty() && self.message.len() <= 16384;
                    if ui
                        .add_enabled_ui(enabled, |ui| {
                            button(ui, Icon::Send, "发送文字", true, 122.).clicked()
                        })
                        .inner
                    {
                        self.send(Command::Text(self.message.clone()))
                    }
                });
            });
        } else {
            let hover = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
            let empty = queue == 0;
            let fg = if hover { ICE } else { rgb(49, 83, 131) };
            let area = Frame::new()
                .fill(if hover {
                    rgb(19, 50, 79)
                } else {
                    rgb(12, 23, 43)
                })
                .corner_radius(12.)
                .stroke(Stroke::new(1., fg))
                .inner_margin(14)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if empty {
                        if portal(ui, hover).clicked() {
                            self.pick()
                        }
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(if hover {
                                    "松开以添加文件"
                                } else {
                                    "拖入文件，或粘贴截图"
                                })
                                .size(21.)
                                .strong(),
                            );
                            hint(
                                ui,
                                if cfg!(windows) {
                                    "Ctrl + V  粘贴文件或图片，确认后发送"
                                } else {
                                    "⌘ V  粘贴文件或图片，确认后发送"
                                },
                            );
                        });
                        ui.add_space(5.);
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(format!("待发送  {queue}"));
                            hint(ui, size(self.draft.queue.iter().map(|f| f.len).sum()));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.link("清空").clicked() {
                                    self.draft.queue.clear()
                                }
                            });
                        });
                        let mut remove = None;
                        ScrollArea::vertical()
                            .id_salt("pending-items")
                            .max_height(195.)
                            .show(ui, |ui| {
                                for (i, f) in self.draft.queue.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        if let Some(img) = &f.preview {
                                            let square = Vec2::splat(62.);
                                            ui.allocate_ui_with_layout(
                                                square,
                                                Layout::centered_and_justified(
                                                    Direction::LeftToRight,
                                                ),
                                                |ui| {
                                                    ui.add(Image::new(img).fit_to_exact_size(
                                                        img.size_vec2()
                                                            * (62. / img.size_vec2().max_elem()),
                                                    ))
                                                    .on_hover_ui(|ui| {
                                                        ui.add(Image::new(img));
                                                    });
                                                },
                                            );
                                        } else {
                                            file_icon(ui, f.source.name(), 62.)
                                        }
                                        ui.vertical(|ui| {
                                            ui.set_width(ui.available_width() - 50.);
                                            ui.add(Label::new(f.source.name()).truncate())
                                                .on_hover_text(f.source.name());
                                            hint(ui, size(f.len));
                                        });
                                        if icon_button(ui, Icon::Close, "移出待发送列表") {
                                            remove = Some(i)
                                        }
                                    });
                                }
                            });
                        if let Some(i) = remove {
                            self.draft.queue.remove(i);
                        }
                    }
                    let width = 162.;
                    ui.horizontal(|ui| {
                        if empty {
                            ui.add_space(((ui.available_width() - width) * 0.5).max(0.));
                        }
                        if button(
                            ui,
                            Icon::Folder,
                            "选择文件",
                            empty,
                            if empty { width } else { 122. },
                        )
                        .clicked()
                        {
                            self.pick()
                        }
                        if !empty {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled_ui(
                                        active
                                            && !loading
                                            && !oversized
                                            && !self.draft.queue.is_empty(),
                                        |ui| {
                                            button(
                                                ui,
                                                Icon::Send,
                                                &format!("发送 {queue} 项"),
                                                true,
                                                122.,
                                            )
                                            .clicked()
                                        },
                                    )
                                    .inner
                                {
                                    self.draft.batch = self.targets.clone();
                                    self.draft.sending = Some(value(&s["generation"]).to_owned());
                                    self.upload_next()
                                }
                            });
                        }
                    });
                })
                .response
                .rect;
            let p = ui.painter();
            for x in [-1., 1.] {
                for y in [-1., 1.] {
                    let c = area.center()
                        + vec2(
                            x * (area.width() / 2. - 10.),
                            y * (area.height() / 2. - 10.),
                        );
                    p.add(Shape::line(
                        vec![c - vec2(x * 10., 0.), c, c - vec2(0., y * 10.)],
                        Stroke::new(1.6, fg),
                    ));
                }
            }
        }
        if active && oversized && !self.draft.text {
            ui.colored_label(
                RED,
                "当前主机或所选收件人仅支持 4 GiB，请升级到 alpha.14 或更新版。",
            );
        } else if s["waiting"] == true {
            hint(
                ui,
                "请在对方电脑的近传窗口顶部核对数字并点「允许连接」。申请有效期 60 秒。",
            );
        } else if !active && (queue > 0 || self.draft.text) {
            hint(
                ui,
                if recipients.is_empty() {
                    "请先连接设备，内容暂存于本机。"
                } else {
                    "请选择收件人，只有选中的设备可以解密。"
                },
            )
        }
    }

    fn sharing(&mut self, ui: &mut Ui, s: &Value) {
        self.composer(ui, s);
        ui.add_space(8.);
        let list = items(&s["items"]);
        ui.horizontal(|ui| {
            title(ui, "共享区");
            tag(ui, &list.len().to_string(), ICE);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                hint(ui, "仅发送方和所选收件人可见")
            });
        });
        ui.separator();
        if list.is_empty() {
            ui.add_space(9.);
            ui.vertical_centered(|ui| {
                hint(ui, "收发的文件和文字会显示在这里");
            });
        }
        for item in list {
            let id = value(&item["id"]);
            ui.push_id(id, |ui| {
                let text = item["text"].as_str();
                let name = value(&item["name"]);
                let len = item["size"].as_u64().unwrap_or(0);
                ui.horizontal(|ui| {
                    file_icon(ui, name, 42.);
                    let copy = attachments::picture(name) && len <= attachments::MAX_COPY;
                    let remove = item["mine"] == true;
                    let actions =
                        108. + if copy { 118. } else { 0. } + if remove { 86. } else { 0. };
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - actions).max(100.));
                        ui.spacing_mut().item_spacing.y = 4.;
                        if let Some(t) = text {
                            ui.add(Label::new(t).truncate())
                                .on_hover_text(t.chars().take(350).collect::<String>());
                        } else {
                            ui.add(Label::new(name).truncate()).on_hover_text(name);
                        }
                        let sender = if remove {
                            local_display(self.server.host_name.as_deref(), s)
                        } else {
                            value(&item["sender"])
                        };
                        let info = format!("{}  ·  {}", sender, size(len));
                        ui.add(Label::new(RichText::new(&info).size(13.).color(MUTED)).truncate())
                            .on_hover_text(info);
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if remove && transfer::item_action(ui, Icon::Undo, "撤回") {
                            self.confirm = Some((
                                "从所有设备的共享区撤回这条内容？",
                                Command::Act("remove", id.to_owned()),
                            ))
                        }
                        if let Some(text) = text {
                            if transfer::item_action(ui, Icon::Copy, "复制") {
                                ui.ctx().copy_text(text.to_owned());
                                self.tell("已复制文字")
                            }
                        } else {
                            if transfer::item_action(ui, Icon::Download, "另存为")
                                && crate::room::filename(name)
                                && let Some(path) =
                                    rfd::FileDialog::new().set_file_name(name).save_file()
                            {
                                self.send(Command::Save(id.to_owned(), path, len))
                            }
                            if copy && transfer::item_action(ui, Icon::Copy, "复制图片") {
                                self.send(Command::CopyImage(id.to_owned(), len))
                            }
                        }
                    });
                });
                ui.separator();
            });
        }
    }
    fn query_once(&self, ip: std::net::Ipv4Addr) {
        crate::known::query_once(self.server.known.clone(), ip, &self.server.runtime);
    }
    fn forget(&mut self, ip: std::net::Ipv4Addr) {
        let result = self.server.known.lock().unwrap().forget(ip);
        if result.is_err() {
            self.tell("无法移除该地址");
        }
    }
    fn dialogs(&mut self, ctx: &Context, s: &Value) {
        if let Some(input) = &mut self.address_input {
            let mut close = false;
            let enabled = self.server.known.lock().unwrap().enabled();
            let mut save = None;
            let mut open = None;
            let modal = Modal::new(Id::new("direct")).frame(panel()).show(ctx, |ui| {
                ui.set_width(365.);
                title(ui, "按地址连接");
                let label = ui.label("另一台电脑的内网 IPv4 或 HTTPS 地址");
                let field = ui.add(TextEdit::singleline(input)
                    .id(Id::new("manual-address"))
                    .char_limit(64)
                    .desired_width(f32::INFINITY))
                    .labelled_by(label.id);
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let help=if enabled {
                    "输入 IP 可查找开启了自动发现的新版电脑。也可输入完整 HTTPS 地址在浏览器打开。"
                }else{
                    "自动发现已关闭。输入 IP 只会查询一次，对方需开启自动发现。也可输入完整 HTTPS 地址在浏览器打开。"
                };
                hint(ui,help);
                let parsed = crate::known::parse(input);
                if !input.is_empty() && let Err(e) = &parsed {
                    ui.colored_label(RED, e.to_string());
                }
                ui.horizontal(|ui| {
                    close = ui.button("取消").clicked();
                    if let Ok((ip, address)) = parsed {
                        if address.is_some() && ui.button("在浏览器打开").clicked() {
                            open = address;
                        }
                        if ui.button("记住并查找").clicked() || enter {
                            save = Some(ip);
                        }
                    }
                });
            });
            if close || modal.should_close() {
                self.address_input = None;
            } else if let Some(addr) = open {
                self.address_input = None;
                if webbrowser::open(&format!("https://{addr}/")).is_err() {
                    self.tell("无法打开浏览器");
                }
            } else if let Some(ip) = save {
                self.address_input = None;
                if lan::networks(self.server.test).iter().any(|n| n.ip == ip) {
                    self.tell("请输入另一台电脑的地址");
                } else {
                    let result = self.server.known.lock().unwrap().remember(ip);
                    if result.is_ok() && !enabled {
                        self.query_once(ip);
                    }
                    self.tell(if result.is_ok() {
                        "已记住，正在查找电脑"
                    } else {
                        "无法保存地址。最多记住 16 台电脑，请检查列表和目录权限。"
                    });
                }
            }
        }
        if let Some(picker) = &mut self.draft.picker
            && let Some(paths) = picker.show(ctx)
        {
            self.draft.folder = Some(picker.folder.clone());
            self.draft.picker = None;
            if !paths.is_empty() {
                self.import(Input::Paths(paths))
            }
        }
        if let Some(dialog) = &mut self.pairing {
            use crate::pairing::Decision;
            match dialog.show(ctx) {
                Decision::Pending => (),
                Decision::Cancel => self.pairing = None,
                Decision::Connect(peer, pin) => {
                    let check = dialog.check.clone();
                    self.pairing = None;
                    self.pending_join = Some((peer, pin, check));
                }
            }
        }
        if let Some((id, name)) = &mut self.rename {
            let mut save = false;
            let mut cancel = false;
            let modal = Modal::new(Id::new("rename"))
                .frame(panel())
                .show(ctx, |ui| {
                    ui.set_width(330.);
                    let label = ui.label(if id.is_empty() {
                        "修改共享昵称"
                    } else {
                        "修改设备名称"
                    });
                    let field = ui
                        .add(
                            TextEdit::singleline(name)
                                .id(Id::new("device-name"))
                                .char_limit(24)
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(label.id);
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    hint(ui, "最多 24 个字符，保存后所有已连接设备可见。");
                    let valid = crate::names::label(name).is_some();
                    ui.horizontal(|ui| {
                        cancel = ui.button("取消").clicked();
                        save = ui.add_enabled(valid, Button::new("保存")).clicked()
                            || (enter && valid);
                    });
                });
            if cancel || modal.should_close() {
                self.rename = None;
            } else if save {
                let cmd = Command::Rename(id.clone(), name.trim().to_owned());
                self.rename = None;
                self.send(cmd);
            }
        }
        self.confirmation(ctx, s);
    }
}
impl eframe::App for App {
    fn clear_color(&self, _: &Visuals) -> [f32; 4] {
        Rgba::from(BG).to_array()
    }
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if self.updates.installing() {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        } else if self.views[0].server.exit.is_cancelled() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        self.poll(ctx);
        self.show(ctx);
    }
}
impl App {
    fn approvals(&mut self, ctx: &Context) {
        // The host may be viewing a remote share or scrolling a long list.
        // Always draw local approvals above those panels, outside the transfer worker.
        let host = &self.views[0].server;
        let requests = host.room.lock().unwrap().requests();
        if requests.is_empty() {
            return;
        }
        let mut decision = None;
        TopBottomPanel::top("host-approvals")
            .frame(
                Frame::new()
                    .fill(rgb(20, 52, 72))
                    .inner_margin(Margin::symmetric(24, 8)),
            )
            .show(ctx, |ui| {
                for request in &requests {
                    let id = value(&request["id"]);
                    ui.push_id(id, |ui| {
                        let changed = request["changed"] == true;
                        let confirm_id = ui.id().with("certificate");
                        let mut verified =
                            ui.data(|d| d.get_temp::<bool>(confirm_id)).unwrap_or(false);
                        if changed {
                            ui.colored_label(
                                Color32::from_rgb(255, 165, 99),
                                format!(
                                    "电脑证书已变化  ·  上次 {}  →  当前 {}，无法确认时请拒绝",
                                    value(&request["previous"]),
                                    value(&request["certificate"])
                                ),
                            );
                            if ui
                                .checkbox(&mut verified, "我已与对方重新核对本机指纹")
                                .changed()
                            {
                                ui.data_mut(|d| d.insert_temp(confirm_id, verified));
                            }
                        }
                        ui.horizontal(|ui| {
                            let kind = value(&request["kind"]);
                            icon(
                                ui,
                                if matches!(kind, "Mac" | "Windows" | "Linux") {
                                    Icon::Screen
                                } else {
                                    Icon::Phone
                                },
                                MINT,
                            );
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - 355.).max(130.));
                                ui.spacing_mut().item_spacing.y = 3.;
                                let name = value(&request["name"]);
                                ui.add(Label::new(RichText::new(name).strong()).truncate())
                                    .on_hover_text(name);
                                hint(
                                    ui,
                                    format!("{}  ·  {}  请求连接本机", kind, value(&request["ip"])),
                                );
                                if let Some(fp) = request["certificate"].as_str() {
                                    let status = if request["known"] == true {
                                        "已自动验证"
                                    } else {
                                        "请核对指纹"
                                    };
                                    ui.label(mono(format!("{status}  {fp}")));
                                } else {
                                    hint(ui, "网页连接 · 无电脑证书");
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled_ui(!changed || verified, |ui| {
                                        action(ui, "允许连接", true)
                                    })
                                    .inner
                                {
                                    decision =
                                        Some((id, if changed { "reverify" } else { "allow" }));
                                }
                                if action(ui, "拒绝", false) {
                                    decision = Some((id, "reject"));
                                }
                                ui.label(
                                    mono(format!("核对码  {}", value(&request["code"]))).size(18.),
                                );
                            });
                        });
                    });
                }
            });
        if let Some((id, op)) = decision
            && let Err(error) = host.decide_pairing(id, op)
        {
            self.views[self.selected].tell(error);
        }
    }
    fn show(&mut self, ctx: &Context) {
        self.updates.poll(ctx, &self.views[0].server);
        let updating = self.updates.open;
        if updating {
            self.updates.dialog(ctx, &self.views);
            // The composer also handles clipboard shortcuts at window scope.
            // Consume private input before drawing any workspace text field,
            // including in the frame that dismisses the authorization dialog.
            ctx.input_mut(|input| {
                paste_gesture(
                    &input.events,
                    &mut self.views[self.selected].draft.paste_seen,
                );
                input.events.retain(|event| {
                    !matches!(
                        event,
                        Event::Text(_)
                            | Event::Paste(_)
                            | Event::Ime(_)
                            | Event::Copy
                            | Event::Cut
                            | Event::Key { .. }
                    )
                });
            });
        }
        let active = &mut self.views[self.selected];
        TopBottomPanel::top("title")
            .exact_height(72.)
            .frame(
                Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(26, 12)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    brand(ui);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.updates.menu(ui);
                        if button(
                            ui,
                            Icon::Globe,
                            if active.remote.is_some() {
                                "本机网页版"
                            } else {
                                "打开网页版"
                            },
                            false,
                            0.,
                        )
                        .clicked()
                            && webbrowser::open(&self.url).is_err()
                        {
                            active.tell("无法打开默认浏览器")
                        }
                        let s = &active.state;
                        let (status, tint) = if let Some(addr) = active.remote {
                            (
                                format!(
                                    "{} · {}",
                                    addr.ip(),
                                    if s["waiting"] == true {
                                        "等待确认"
                                    } else if s["connected"] == true {
                                        "已连接"
                                    } else {
                                        "连接中"
                                    }
                                ),
                                ICE,
                            )
                        } else if s["connected"] == true {
                            (format!("已连接 {} 台", items(&s["devices"]).len()), MINT)
                        } else if s["inviteCollapsed"] == true && s["pin"].is_null() {
                            ("邀请已过期".into(), MUTED)
                        } else if s["pin"].is_string() {
                            ("等待配对".into(), ICE)
                        } else if s["waiting"] == true {
                            ("等待确认".into(), ICE)
                        } else {
                            ("未连接".into(), MUTED)
                        };
                        tag(ui, &format!("●  {status}"), tint);
                    });
                });
            });
        self.approvals(ctx);
        let tabs: Vec<_> = self.views.iter().map(|v| v.remote).collect();
        let mut next = self.selected;
        if tabs.len() > 1 {
            let reminder = self.views[0]
                .server
                .nearby
                .lock()
                .unwrap()
                .peers
                .iter()
                .any(|p| p.requested());
            TopBottomPanel::top("rooms")
                .frame(
                    Frame::new()
                        .fill(PANEL)
                        .inner_margin(Margin::symmetric(20, 8)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        hint(ui, "共享区");
                        for (i, view) in self.views.iter().enumerate() {
                            let computer = if view.remote.is_some() {
                                view.state["hostName"].as_str()
                            } else {
                                view.server.host_name.as_deref()
                            };
                            let mut name = match view.remote {
                                None => local_tab(computer, items(&view.state["devices"]).len()),
                                Some(addr) => remote_tab(addr.ip(), computer),
                            };
                            if i == 0 && reminder {
                                name.push_str(" · 配对提醒");
                            } else if view.busy {
                                name.push_str(" · 处理中");
                            } else if view.state["waiting"] == true {
                                name.push_str(" · 申请中");
                            }
                            let tab =
                                ui.add(
                                    Button::new(
                                        RichText::new(name)
                                            .size(15.)
                                            .color(if i == self.selected { ICE } else { INK }),
                                    )
                                    .min_size(vec2(96., 32.))
                                    .selected(i == self.selected),
                                );
                            if tab.clicked() {
                                next = i;
                            }
                            if let Some(full) = computer {
                                tab.on_hover_text(full);
                            }
                        }
                    });
                });
        }
        let view = &mut self.views[self.selected];
        view.draw(ctx, &tabs, updating || self.updates.open);
        if let Some((peer, pin, check)) = view.pending_join.take() {
            self.join_checked(peer, pin, check);
        } else {
            self.selected = next;
        }
    }
}

impl Workspace {
    fn poll(&mut self, ctx: &Context) -> Option<String> {
        while let Ok(update) = self.rx.try_recv() {
            match update {
                Update::Closed(reason) => return Some(reason),
                Update::State(s) => {
                    if self.state["generation"] != s["generation"] {
                        if self.state["connected"] == true || self.state["pin"].is_string() {
                            self.message.clear();
                            self.draft.queue.clear();
                            self.draft.sending = None;
                            self.draft.loading = None;
                            self.draft.picker = None;
                        }
                        self.transfer = None;
                        self.confirm = None;
                        self.rename = None;
                        self.qr = None;
                    }
                    if let Some((id, _)) = &self.rename
                        && !id.is_empty()
                        && !items(&s["devices"])
                            .iter()
                            .any(|device| device["id"] == *id)
                    {
                        self.rename = None;
                    }
                    if !self.server.test
                        && self.state["connected"] != true
                        && s["connected"] == true
                        && let Some(std::net::SocketAddr::V4(addr)) = self.remote
                        && items(&s["devices"]).iter().any(|d| d["mine"] == true)
                    {
                        let saved = self.server.known.lock().unwrap().remember(*addr.ip());
                        if saved.is_err() {
                            self.tell("已连接，未能保存主机地址。请检查已记住的电脑。");
                        }
                    }
                    let peers = items(&s["recipients"]);
                    let previous = items(&self.state["recipients"]);
                    if self.state["generation"] != s["generation"] || previous.is_empty() {
                        self.targets.clear();
                        if peers.len() == 1 {
                            self.targets.push(value(&peers[0]["key"]).to_owned());
                        }
                    } else if previous
                        .iter()
                        .map(|d| &d["key"])
                        .ne(peers.iter().map(|d| &d["key"]))
                    {
                        self.targets.clear();
                    }
                    self.generation = value(&s["generation"]).to_owned();
                    self.state = s;
                }
                Update::Progress(progress) => self.transfer = Some((progress, Instant::now())),
                Update::Notice(msg) => self.tell(msg),
                Update::Image(img) => {
                    ctx.copy_image(img);
                    self.tell("已复制图片")
                }
                Update::Done(result, text) => {
                    self.busy = false;
                    match result {
                        Ok(()) => {
                            if text {
                                self.message.clear()
                            }
                            if self.draft.sending.is_some() && !self.draft.queue.is_empty() {
                                self.draft.queue.remove(0);
                                self.upload_next()
                            }
                        }
                        Err(e) => {
                            self.draft.sending = None;
                            self.transfer = None;
                            self.tell(e.to_string())
                        }
                    }
                }
            }
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|n| n.1.elapsed().as_secs() > 7)
        {
            self.notice = None
        }
        if let Some(rx) = &self.draft.loading {
            match rx.try_recv() {
                Ok(result) => {
                    self.draft.loading = None;
                    match result {
                        Ok(input) => self.imported(ctx, input),
                        Err(e) => self.tell(e.to_string()),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.draft.loading = None;
                    self.tell("内容读取失败，请重试")
                }
                _ => {}
            }
        }
        None
    }
    fn draw(&mut self, ctx: &Context, tabs: &[Option<std::net::SocketAddr>], updating: bool) {
        let modal = updating
            || self.address_input.is_some()
            || self.rename.is_some()
            || self.confirm.is_some()
            || self.pairing.is_some()
            || self.draft.picker.is_some();
        let paste = ctx.input(|i| paste_gesture(&i.events, &mut self.draft.paste_seen));
        if !modal && !self.busy && self.draft.loading.is_none() {
            if paste {
                self.paste(ctx)
            }
            let paths: Vec<_> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect()
            });
            if !paths.is_empty() {
                self.import(Input::Paths(paths))
            }
        }
        let s = self.state.take();
        TopBottomPanel::bottom("status")
            .exact_height(42.)
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(24, 5)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if self.busy && self.transfer.is_none() {
                        ui.spinner();
                        hint(
                            ui,
                            if self.unlocking {
                                "正在准备证书，请留意 Mac 授权提示…"
                            } else {
                                "正在处理…"
                            },
                        )
                    } else if let Some((msg, _)) = &self.notice {
                        ui.colored_label(
                            if msg.starts_with("已复制") {
                                MINT
                            } else {
                                RED
                            },
                            msg,
                        );
                    } else {
                        hint(ui, "局域网直连   /   关闭窗口将结束共享")
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        hint(ui, format!("v{}", env!("CARGO_PKG_VERSION")))
                    });
                });
            });
        self.transfers(ctx, &s);
        CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(20, 4)))
            .show(ctx, |ui| {
                let h = ui.available_height();
                ui.spacing_mut().item_spacing.x = 16.;
                let w = (ui.available_width() * 0.30).clamp(258., 322.);
                ui.horizontal_top(|ui| {
                    ui.add_enabled_ui(!self.busy && !s.is_null(), |ui| {
                        panel().show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(w - 38.);
                                ui.set_height(h - 38.);
                                ui.spacing_mut().item_spacing.x = 9.;
                                ScrollArea::vertical()
                                    .id_salt(("network-scroll", self.remote))
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        if s.is_null() {
                                            ui.spinner();
                                        } else {
                                            self.connection(ui, &s, tabs.len() > 1);
                                            self.nearby(ui, &s, tabs);
                                        }
                                    });
                            });
                        });
                        panel().show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.set_height(h - 38.);
                                ui.spacing_mut().item_spacing.x = 10.;
                                ScrollArea::vertical()
                                    .id_salt(("files-scroll", self.remote))
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| self.sharing(ui, &s));
                            });
                        });
                    });
                });
            });
        self.dialogs(ctx, &s);
        self.state = s;
    }
}

// egui-winit turns a paste press into a text event only when the clipboard
// has text. A file or screenshot may produce just the V key release.
fn paste_gesture(events: &[Event], seen: &mut bool) -> bool {
    let mut paste = false;
    for event in events {
        match event {
            Event::Paste(_) => {
                paste = true;
                *seen = true
            }
            Event::Key {
                key: Key::V,
                pressed: false,
                modifiers,
                ..
            } => {
                paste |= modifiers.command && !*seen;
                *seen = false;
            }
            Event::WindowFocused(false) => *seen = false,
            _ => {}
        }
    }
    paste
}
fn file_icon(ui: &mut Ui, name: &str, side: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let photo = crate::picker::is_photo(name);
    let color = if photo { MINT } else { ICE };
    ui.painter().rect_filled(r, 8., color.gamma_multiply(0.12));
    glyph(
        ui.painter(),
        r.center(),
        if photo {
            Icon::Photo
        } else if name == "文字" {
            Icon::Text
        } else {
            Icon::File
        },
        color,
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_tab_keeps_address_even_when_name_is_missing_or_long() {
        let ip = "192.168.1.3".parse().unwrap();
        assert_eq!(remote_tab(ip, Some(" JACKING ")), "JACKING · 192.168.1.3");
        for host in [None, Some(""), Some("  ")] {
            assert_eq!(remote_tab(ip, host), "192.168.1.3");
        }
        assert_eq!(
            remote_tab(ip, Some(&"传".repeat(255))),
            format!("{}… · 192.168.1.3", "传".repeat(18))
        );
    }
    #[test]
    fn computer_name_and_shared_alias_are_distinct() {
        let label = "Studio 笔记本";
        let computer = Some(label);
        let default = if cfg!(windows) {
            "Windows 01"
        } else {
            "Mac 01"
        };
        let mut state = serde_json::json!({"self":default});
        assert_eq!(local_display(computer, &state), label);
        assert_eq!(local_display(None, &state), default);
        state["self"] = Value::from("工作电脑");
        assert_eq!(local_display(computer, &state), "工作电脑");
        state["self"] = Value::from(default);
        state["selfCustom"] = Value::Bool(true);
        assert_eq!(local_display(computer, &state), default);
        state["selfCustom"] = Value::Bool(false);
        assert_eq!(local_display(computer, &state), label);
        assert_eq!(local_tab(None, 0), "本机 · 0 台");
        assert_eq!(
            local_tab(Some(&"传".repeat(255)), 3),
            format!("本机 · {}… · 3 台", "传".repeat(18))
        );
    }

    #[test]
    fn host_approval_is_visible_and_clickable_across_views() -> anyhow::Result<()> {
        use reqwest::blocking::Client;
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (host, origin) = rt.block_on(Server::start(true))?;
        rt.block_on(host.configure("on", "127.0.0.1"))?;
        let (peer, pin) = {
            let room = host.room.lock().unwrap();
            let session = room.session.as_ref().unwrap();
            (
                Peer {
                    addr: (session.net.ip, session.port).into(),
                    root: session.root.clone(),
                    platform: "Windows",
                },
                room.pin.clone().unwrap(),
            )
        };
        let ctx = Context::default();
        let mut app = App::new(&ctx, host.clone(), origin.clone());
        let browser = Client::builder().no_proxy().build()?;
        let web_state = || -> anyhow::Result<Value> {
            let bytes = browser
                .post(format!("{origin}/api/state"))
                .header("Origin", &origin)
                .header("X-Session", &host.admin)
                .send()?
                .error_for_status()?
                .bytes()?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let wait = |app: &mut App, ready: fn(&App) -> bool| {
            let start = Instant::now();
            loop {
                app.poll(&ctx);
                if ready(app) {
                    return;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(6),
                    "desktop state timed out"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let frame = |app: &mut App, events| {
            ctx.run(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(840., 620.))),
                    ..Default::default()
                },
                |ctx| app.show(ctx),
            )
        };
        let locate = |output: &FullOutput, label: &str| {
            output.shapes.iter().find_map(|s| {
                if let Shape::Text(t) = &s.shape
                    && t.galley.text().contains(label)
                {
                    let pos = t.pos + t.galley.rect.center().to_vec2();
                    if s.clip_rect.contains(pos) {
                        return Some(pos);
                    }
                }
                None
            })
        };
        wait(&mut app, |a| a.views[0].state["pin"].is_string());
        // A real native guest uses the same TLS listener as a second computer.
        app.join(peer, pin);
        wait(&mut app, |a| {
            a.views[1].state["waiting"] == true && items(&a.views[0].state["requests"]).len() == 1
        });
        let state = web_state()?;
        let code = value(&state["requests"][0]["code"]);
        assert!(code.len() == 6 && app.views[1].state["code"] == code);
        // Keep the guest worker alive, but first render a host with no tab bar.
        let guest = app.views.pop().unwrap();
        app.selected = 0;
        // The transfer worker may be busy and its last HTTP snapshot stale.
        app.views[0].state["requests"] = Value::Null;
        app.views[0].busy = true;
        let home = frame(&mut app, vec![]);
        assert!(
            locate(&home, "允许连接").is_some(),
            "approval missing in local view"
        );
        assert!(locate(&home, code).is_some());
        assert!(locate(&home, "LanBridge Test").is_some());
        assert!(locate(&home, "请求连接本机").is_some());
        app.views.push(guest);
        app.selected = 1;
        let remote = frame(&mut app, vec![]);
        assert!(
            locate(&remote, "拒绝").is_some(),
            "approval missing in remote view"
        );
        let pos = locate(&remote, "允许连接").expect("visible host approval");
        for pressed in [true, false] {
            frame(
                &mut app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        wait(&mut app, |a| {
            a.views.iter().all(|v| v.state["connected"] == true)
        });
        assert!(items(&web_state()?["requests"]).is_empty());
        assert!(locate(&frame(&mut app, vec![]), "允许连接").is_none());
        assert_eq!(app.selected, 1);
        app.views[0].busy = false;
        // Distinguish the local client name from the host name in this loopback test.
        app.views[1].server.host_name = Some("Studio 笔记本".into());
        let output = frame(&mut app, vec![]);
        assert!(locate(&output, "Studio 笔记本").is_some());
        assert!(locate(&output, "改名").is_some());
        assert_eq!(app.views[1].state["selfCustom"], false);
        assert!(!web_state()?.to_string().contains("Studio 笔记本"));
        app.views[1].send(Command::Rename(String::new(), "工作电脑".into()));
        wait(&mut app, |a| {
            a.views[1].state["selfCustom"] == true && !a.views[1].busy
        });
        let output = frame(&mut app, vec![]);
        assert!(locate(&output, "工作电脑").is_some());
        assert!(locate(&output, "Studio 笔记本").is_none());
        app.views[1].send(Command::Text("guest message".into()));
        wait(&mut app, |a| {
            a.views.iter().all(|v| items(&v.state["items"]).len() == 1)
        });
        for index in [0, 1] {
            app.selected = index;
            app.views[index].draft.text = true;
            let output = frame(&mut app, vec![]);
            assert!(locate(&output, "guest message").is_some());
            assert_eq!(locate(&output, "撤回").is_some(), index == 1);
        }
        let click = |app: &mut App, label: &str| {
            for _ in 0..3 {
                frame(app, vec![]);
            }
            let pos = locate(&frame(app, vec![]), label).expect("visible action");
            for pressed in [true, false] {
                frame(
                    app,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        click(&mut app, "撤回");
        frame(&mut app, vec![]);
        let modal = frame(&mut app, vec![]);
        assert!(locate(&modal, "撤回文字").is_some());
        assert!(locate(&modal, "已保存的副本").is_some());
        click(&mut app, "取消");
        assert!(app.views[1].confirm.is_none());
        assert_eq!(items(&web_state()?["items"]).len(), 1);
        click(&mut app, "撤回");
        click(&mut app, "确认撤回");
        wait(&mut app, |a| {
            a.views.iter().all(|v| items(&v.state["items"]).is_empty())
        });
        let progress = client::Progress {
            name: "演示素材.zip".into(),
            saving: false,
            total: 500_000_000,
            bytes: 310_000_000,
            speed: 38_000_000.,
            retry: 0,
            finished: false,
            cancel: Default::default(),
        };
        let cancel = progress.cancel.clone();
        app.views[1].transfer = Some((progress, Instant::now()));
        app.views[1].busy = true;
        let transfer = frame(&mut app, vec![]);
        for label in ["38.0 MB/s", "还需约 0:05", "62%", "演示素材.zip"] {
            assert!(locate(&transfer, label).is_some(), "{label}");
        }
        click(&mut app, "取消");
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        host.shutdown();
        Ok(())
    }
    // Connect the real UI workers to three independent loopback TLS hosts.
    // A browser-style phone already occupies one slot on the local host.
    #[test]
    fn phone_and_remote_desktops_are_independent() -> anyhow::Result<()> {
        use reqwest::{Certificate, blocking::Client};
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let start = || -> anyhow::Result<_> {
            let (server, origin) = rt.block_on(Server::start(true))?;
            rt.block_on(server.configure("on", "127.0.0.1"))?;
            let room = server.room.lock().unwrap();
            let session = room.session.as_ref().unwrap();
            let peer = Peer {
                addr: (session.net.ip, session.port).into(),
                root: session.root.clone(),
                platform: "Mac",
            };
            let pin = room.pin.clone().unwrap();
            drop(room);
            Ok((server, origin, peer, pin))
        };
        fn allow(server: &Server) {
            let mut room = server.room.lock().unwrap();
            let id = room.state("host")["requests"][0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            room.action("host", "allow", &id, "", "").unwrap();
        }
        fn until(app: &mut App, ctx: &Context, ready: impl Fn(&App) -> bool) {
            let start = Instant::now();
            loop {
                app.poll(ctx);
                if ready(app) {
                    return;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(6),
                    "session did not reach expected state"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let (home, origin, phone_host, pin) = start()?;
        let phone = Client::builder()
            .no_proxy()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .add_root_certificate(Certificate::from_der(&phone_host.root)?)
            .build()?;
        let url = format!("https://{}", phone_host.addr);
        let post = |op: &str| phone.post(format!("{url}/api/{op}")).header("Origin", &url);
        let phone_secret = crate::seal::generate();
        let joined: Value = serde_json::from_slice(
            &post("join")
                .header("X-Device", "iPhone")
                .header("X-Public-Key", crate::seal::public(&phone_secret))
                .header("X-Value", pin)
                .send()?
                .error_for_status()?
                .bytes()?,
        )?;
        let token = value(&joined["token"]);
        let state = || -> anyhow::Result<Value> {
            Ok(serde_json::from_slice(
                &post("state")
                    .header("X-Session", token)
                    .send()?
                    .error_for_status()?
                    .bytes()?,
            )?)
        };
        assert!(state()?.get("hostName").is_none());
        allow(&home);
        assert_eq!(state()?["hostName"], "LanBridge Test");
        {
            let r = home.room.lock().unwrap();
            let s = r.state("host");
            assert!(r.desktop_ip(value(&s["devices"][0]["id"])).is_none());
        }
        let ctx = Context::default();
        let mut app = App::new(&ctx, home.clone(), origin);
        until(&mut app, &ctx, |a| a.views[0].state["connected"] == true);
        assert_eq!(app.views[0].state["devices"][0]["name"], "iPhone 01");
        app.views[0].message = "本机草稿".into();
        let (a, _, first, first_pin) = start()?;
        let (b, _, second, second_pin) = start()?;
        app.join(first.clone(), first_pin.clone());
        until(&mut app, &ctx, |a| a.views[1].state["waiting"] == true);
        app.views[1].send(Command::Leave);
        until(&mut app, &ctx, |app| {
            app.views.len() == 1 && a.room.lock().unwrap().pending.is_empty()
        });
        // Leaving a pending request must not enroll either peer.
        assert!(!home.room.lock().unwrap().trust.peer(&first)?.known());
        assert!(!a.room.lock().unwrap().trust.peer(&first)?.known());
        app.join(first.clone(), first_pin);
        app.join(second, second_pin);
        until(&mut app, &ctx, |app| {
            app.views[1..].iter().all(|v| v.state["waiting"] == true)
        });
        allow(&a);
        allow(&b);
        until(&mut app, &ctx, |app| {
            app.views.iter().all(|v| v.state["connected"] == true)
        });
        // Independent stores, one connection direction. The test instances
        // use the same test CA but different ports and freshly issued leaves.
        assert!(home.room.lock().unwrap().trust.peer(&first)?.known());
        assert!(a.room.lock().unwrap().trust.peer(&first)?.known());
        assert!(b.room.lock().unwrap().trust.peer(&first)?.known());
        // Render both the phone host and guest at the minimum supported size.
        for i in [0, 1, 2] {
            app.selected = i;
            let rendered = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(840., 620.))),
                    ..Default::default()
                },
                |ctx| app.show(ctx),
            );
            let visible = |text: &str| {
                rendered.shapes.iter().any(
                    |shape| matches!(&shape.shape,Shape::Text(t) if t.galley.text().contains(text)),
                )
            };
            assert!(visible("附近的电脑"));
            assert!(visible("自动发现"));
            assert!(visible("本机 · LanBridge Test · 1 台"));
            assert!(visible("LanBridge Test · 127.0.0.1"));
            if i == 0 {
                assert!(visible("暂停配对"));
                assert!(visible(value(&app.views[i].state["address"])));
                assert!(app.views[i].qr.is_some());
            } else {
                assert!(visible("LanBridge Test"));
                assert!(visible("主机 IP"));
            }
        }
        app.selected = 0;
        // Use the discovery switch with an active phone and two desktop connections.
        for enabled in [false, true] {
            let frame = ctx.run(RawInput::default(), |ctx| app.show(ctx));
            let pos = frame
                .shapes
                .iter()
                .find_map(|s| {
                    if let Shape::Text(t) = &s.shape
                        && t.galley.text() == "自动发现"
                    {
                        let p = t.pos + t.galley.rect.center().to_vec2();
                        assert!(s.clip_rect.contains(p));
                        return Some(p);
                    }
                    None
                })
                .expect("visible discovery switch");
            for pressed in [true, false] {
                let _ = ctx.run(
                    RawInput {
                        events: vec![
                            Event::PointerMoved(pos),
                            Event::PointerButton {
                                pos,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ctx| app.show(ctx),
                );
            }
            assert_eq!(home.known.lock().unwrap().enabled(), enabled);
            let result = ctx.run(RawInput::default(), |ctx| app.show(ctx));
            let stopped = result.shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Text(t) if t.galley.text().contains("已停止广播"))
            });
            assert_eq!(stopped, !enabled);
            assert!(app.views[0].qr.is_some());
            assert!(app.views.iter().all(|v| v.state["connected"] == true));
        }
        let original = app.views[0].state["pin"].clone();
        for (op, folded) in [("collapse", true), ("expand", false)] {
            app.views[0].act(op, "");
            until(&mut app, &ctx, |a| {
                a.views[0].state["inviteCollapsed"] == folded && !a.views[0].busy
            });
            let frame = ctx.run(RawInput::default(), |ctx| app.show(ctx));
            let text = if folded { "展开" } else { "收起" };
            assert!(
                frame
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text()==text))
            );
            assert_eq!(app.views[0].qr.is_some(), !folded);
            assert!(app.views[0].state["pin"] == original);
        }
        for (op, shown) in [("pause", false), ("invite", true)] {
            app.views[0].act(op, "");
            until(&mut app, &ctx, |a| {
                a.views[0].state["pin"].is_string() == shown
            });
            let _ = ctx.run(RawInput::default(), |ctx| app.show(ctx));
            assert_eq!(app.views[0].qr.is_some(), shown);
            assert_eq!(app.views.len(), 3);
        }
        app.selected = 2;
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), b"desktop-only")?;
        let generation = app.views[1].generation.clone();
        app.views[1].send(Command::Upload(
            Source::Path(file.path().to_owned()),
            generation,
        ));
        app.views[2].send(Command::Text("另一台电脑".into()));
        let (envelope, _) = crate::seal::Envelope::create(
            &phone_secret,
            &app.views[0].generation,
            &[value(&state()?["hostKey"]).into()],
            "text",
            "来自手机".len() as u64,
            "来自手机",
        )?;
        post("text")
            .header("X-Session", token)
            .header("X-Generation", &app.views[0].generation)
            .body(serde_json::to_vec(&envelope)?)
            .send()?
            .error_for_status()?;
        until(&mut app, &ctx, |app| {
            app.views
                .iter()
                .all(|v| items(&v.state["items"]).len() == 1 && !v.busy)
        });
        assert_eq!(app.views[0].message, "本机草稿");
        assert_eq!(app.views[0].state["items"][0]["text"], "来自手机");
        assert_eq!(app.views[1].state["items"][0]["size"], 12);
        assert_eq!(app.views[2].state["items"][0]["text"], "另一台电脑");
        app.views[1].send(Command::Leave);
        until(&mut app, &ctx, |app| app.views.len() == 2);
        assert_eq!(app.selected, 1);
        assert_eq!(app.views[1].state["items"][0]["text"], "另一台电脑");
        rt.block_on(b.configure("off", ""))?;
        until(&mut app, &ctx, |app| app.views.len() == 1);
        let after = state()?;
        assert_eq!(items(&after["items"]).len(), 1);
        assert!(!after.to_string().contains("来自手机"));
        assert_eq!(app.selected, 0);
        for server in [a, b, home] {
            server.shutdown();
        }
        Ok(())
    }
    #[test]
    fn paste_shortcut_handles_screenshots_and_deduplicates_text() {
        let mut seen = false;
        let release = Event::Key {
            key: Key::V,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        assert!(paste_gesture(std::slice::from_ref(&release), &mut seen));
        assert!(paste_gesture(&[Event::Paste("text".into())], &mut seen));
        assert!(!paste_gesture(&[release], &mut seen))
    }
}
