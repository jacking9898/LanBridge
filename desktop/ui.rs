use crate::{
    attachments::{self, Import, Input, Source},
    picker::Picker,
    theme::*,
};
use crate::{
    client::{self, Command, Update},
    lan::{self, Nearby, Peer},
    server::Server,
};
use eframe::egui::{Frame, *};
use serde_json::Value;
use std::path::PathBuf;
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender},
    },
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
    paste_seen: bool,
}
pub struct App {
    server: Server,
    url: String,
    state: Value,
    remote: Option<String>,
    networks: Vec<lan::Network>,
    nic: usize,
    nearby: Arc<Mutex<Nearby>>,
    peer: Option<Peer>,
    pin: String,
    verified: bool,
    tx: Sender<Command>,
    rx: Receiver<Update>,
    busy: bool,
    unlocking: bool,
    invite_open: bool,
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
pub fn size(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB"] {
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
        let url = format!("{origin}/#{}", server.admin);
        let (tx, rx) = client::worker(server.clone(), origin);
        let networks = lan::networks(server.test);
        let nearby = if server.test {
            Default::default()
        } else {
            lan::discover()
        };
        Self {
            server,
            url,
            tx,
            rx,
            networks,
            nearby,
            state: Value::Null,
            remote: None,
            peer: None,
            pin: String::new(),
            verified: false,
            busy: false,
            unlocking: false,
            invite_open: false,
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
            self.unlocking = cfg!(target_os = "macos")
                && matches!(&cmd, Command::Act("on" | "trust" | "certificate", _));
            self.busy = self.tx.send(cmd).is_ok();
            self.notice = None
        }
    }
    fn act(&mut self, op: &'static str, arg: &str) {
        self.send(Command::Act(op, arg.into()))
    }
    fn qr(&mut self, ui: &mut Ui, data: String) {
        if self.qr.as_ref().is_none_or(|q| q.0 != data) {
            self.qr = qrcode::QrCode::new(data.as_bytes())
                .ok()
                .map(|code| (data, code));
        }
        let Some((_, code)) = &self.qr else { return };
        let n = code.width();
        let k = (182. / (n + 8) as f32).floor();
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

    fn idle(&mut self, ui: &mut Ui) {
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
        ui.add_space(9.);
        ui.separator();
        ui.add_space(4.);
        ui.horizontal(|ui| {
            icon(ui, Icon::Screen, ICE);
            title(ui, "附近的电脑");
        });
        let (peers, failed) = {
            let n = self.nearby.lock().unwrap();
            (n.peers.clone(), n.failed)
        };
        if failed {
            hint(ui, "未能启动发现服务，请检查是否重复打开了近传。")
        } else if peers.is_empty() {
            radar(ui);
            ui.vertical_centered(|ui| {
                ui.label("正在搜索设备");
                hint(ui, "在另一台电脑上开启配对");
            });
        } else {
            for peer in peers {
                let name = format!("{}   {}", peer.platform, peer.addr.ip());
                if button(ui, Icon::Screen, &name, false, ui.available_width()).clicked() {
                    self.peer = Some(peer);
                    self.verified = false;
                    self.pin.clear()
                }
            }
        }
    }
    fn connection(&mut self, ui: &mut Ui, s: &Value) {
        if let Some(addr) = &self.remote {
            title(
                ui,
                if s["waiting"] == true {
                    "等待主机确认"
                } else {
                    "已连接主机"
                },
            );
            ui.label(mono(addr.trim_start_matches("https://")));
            if s["waiting"] == true {
                hint(ui, "请与主机核对数字");
                ui.label(mono(value(&s["code"])).size(30.));
            }
            if let Some(name) = s["self"].as_str() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(name);
                    if ui.link("改名").clicked() {
                        ui.memory_mut(|m| m.request_focus(Id::new("device-name")));
                        self.rename = Some((String::new(), name.to_owned()));
                    }
                });
            }
            if action(ui, "断开本机", false) {
                self.confirm = Some(("断开并撤回本机发送的内容？", Command::Leave))
            }
            return;
        }
        let ca = &s["enrollment"];
        if ca.is_object() {
            title(ui, "首次连接手机");
            hint(ui, "扫码打开设置页，安装前核对完整指纹");
            ui.vertical_centered(|ui| self.qr(ui, value(&ca["url"]).into()));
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
        if s["address"].is_null() {
            self.idle(ui);
            return;
        }
        let connected = s["connected"] == true;
        if connected {
            ui.horizontal(|ui| {
                icon(ui, Icon::Nodes, MINT);
                title(ui, "已连接设备");
                tag(ui, &format!("{} / 3", items(&s["devices"]).len()), MINT);
            });
            for device in items(&s["devices"]) {
                Frame::new()
                    .fill(RAISED)
                    .inner_margin(11)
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
            if items(&s["devices"]).len() < 3 {
                if button(
                    ui,
                    if self.invite_open {
                        Icon::Close
                    } else {
                        Icon::Plus
                    },
                    if self.invite_open {
                        "收起邀请"
                    } else {
                        "添加设备"
                    },
                    false,
                    ui.available_width(),
                )
                .clicked()
                {
                    self.invite_open = !self.invite_open;
                    if self.invite_open && s["pin"].is_null() {
                        self.act("invite", "")
                    }
                }
                if s["pin"].is_string() && ui.link("暂停接收新设备").clicked() {
                    self.invite_open = false;
                    self.act("pause", "")
                }
            }
        }
        if let Some(pin) = s["pin"].as_str()
            && (!connected || self.invite_open)
        {
            if !connected {
                title(ui, "等待设备连接");
                hint(ui, "手机扫码，电脑输入下方配对码");
            }
            ui.vertical_centered(|ui| {
                self.qr(ui, format!("{}/#{pin}", value(&s["address"])));
                ui.label(mono(format!("{}  {}", &pin[..3], &pin[3..])).size(30.));
                if !connected {
                    let t = s["inviteSeconds"].as_u64().unwrap_or(0);
                    hint(ui, format!("配对码 {:02}:{:02} 后过期", t / 60, t % 60));
                } else {
                    hint(ui, "配对码每 5 分钟自动更新")
                }
            });
            ui.label(mono(value(&s["address"])));
            hint(
                ui,
                format!(
                    "电脑核对指纹  {}",
                    value(&s["rootFingerprint"]).get(..12).unwrap_or("")
                ),
            );
        }
        ui.separator();
        if connected {
            hint(ui, "30 分钟没有收发将清空共享区")
        }
        if ui.button(RichText::new("结束共享").color(RED)).clicked() {
            self.confirm = Some((
                "断开全部设备并清空共享区？",
                Command::Act("off", String::new()),
            ))
        }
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
                if self.draft.text && ctx.memory(|m| m.has_focus(Id::new("composer"))) =>
            {
                // Leave the original egui paste event to TextEdit.
                if t.len() > 16384 {
                    self.tell("文字不能超过 16 KB");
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
                    self.tell("文字不能超过 16 KB");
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
        let active = s["connected"] == true || s["pin"].is_string();
        let loading = self.draft.loading.is_some();
        let queue = self.draft.queue.len();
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
                if loading {
                    ui.spinner();
                } else {
                    hint(
                        ui,
                        if self.draft.text {
                            "最多 16 KB"
                        } else {
                            "单文件最大 4 GiB"
                        },
                    );
                }
            });
        });
        ui.add_space(3.);
        if self.draft.text {
            let field = TextEdit::multiline(&mut self.message)
                .id(Id::new("composer"))
                .desired_rows(7)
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
                                        active && !loading && !self.draft.queue.is_empty(),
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
        if !active && (queue > 0 || self.draft.text) {
            hint(ui, "内容仅保留在本机，开启配对或连接电脑后即可发送。")
        }
    }

    fn sharing(&mut self, ui: &mut Ui, s: &Value) {
        for d in items(&s["requests"]) {
            Frame::new()
                .fill(rgb(20, 52, 72))
                .inner_margin(12)
                .corner_radius(10.)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(format!(
                        "{}  ·  {}   请求连接",
                        value(&d["name"]),
                        value(&d["ip"])
                    ));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(mono(format!("核对码  {}", value(&d["code"]))).size(18.));
                        if action(ui, "允许连接", true) {
                            self.act("allow", value(&d["id"]))
                        }
                        if action(ui, "拒绝", false) {
                            self.act("reject", value(&d["id"]))
                        }
                    });
                });
        }
        self.composer(ui, s);
        ui.add_space(8.);
        let list = items(&s["items"]);
        ui.horizontal(|ui| {
            title(ui, "共享区");
            tag(ui, &list.len().to_string(), ICE);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                hint(ui, "所有已授权设备可见")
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
                    let remove = self.remote.is_none() || item["mine"] == true;
                    let actions =
                        90. + if copy { 100. } else { 0. } + if remove { 70. } else { 0. };
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - actions).max(100.));
                        ui.spacing_mut().item_spacing.y = 4.;
                        if let Some(t) = text {
                            ui.add(Label::new(t).truncate())
                                .on_hover_text(t.chars().take(350).collect::<String>());
                        } else {
                            ui.add(Label::new(name).truncate()).on_hover_text(name);
                        }
                        hint(ui, format!("{}  ·  {}", value(&item["sender"]), size(len)));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if remove && ui.button("撤回").clicked() {
                            self.confirm = Some((
                                "从所有设备的共享区撤回这条内容？",
                                Command::Act("remove", id.to_owned()),
                            ))
                        }
                        if let Some(text) = text {
                            if action(ui, "复制", false) {
                                ui.ctx().copy_text(text.to_owned());
                                self.tell("已复制文字")
                            }
                        } else {
                            if action(ui, "另存为", false)
                                && crate::room::filename(name)
                                && let Some(path) =
                                    rfd::FileDialog::new().set_file_name(name).save_file()
                            {
                                self.send(Command::Save(id.to_owned(), path, len))
                            }
                            if copy && action(ui, "复制图片", false) {
                                self.send(Command::CopyImage(id.to_owned(), len))
                            }
                        }
                    });
                });
                ui.separator();
            });
        }
    }
    fn dialogs(&mut self, ctx: &Context) {
        if let Some(picker) = &mut self.draft.picker
            && let Some(paths) = picker.show(ctx)
        {
            self.draft.folder = Some(picker.folder.clone());
            self.draft.picker = None;
            if !paths.is_empty() {
                self.import(Input::Paths(paths))
            }
        }
        if let Some(peer) = self.peer.clone()
            && Modal::new(Id::new("peer"))
                .frame(panel())
                .show(ctx, |ui| {
                    ui.set_width(360.);
                    title(ui, &format!("连接 {} · {}", peer.platform, peer.addr.ip()));
                    hint(ui, "核对主机上的证书指纹前 12 位，确认一致再输入配对码。");
                    ui.label(
                        RichText::new(&peer.fingerprint()[..12])
                            .monospace()
                            .size(23.)
                            .color(ICE),
                    );
                    ui.checkbox(&mut self.verified, "指纹一致");
                    ui.add(
                        TextEdit::singleline(&mut self.pin)
                            .char_limit(6)
                            .hint_text("6 位配对码"),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                self.verified
                                    && self.pin.len() == 6
                                    && self.pin.bytes().all(|c| c.is_ascii_digit()),
                                Button::new("申请连接"),
                            )
                            .clicked()
                        {
                            self.peer = None;
                            let pin = std::mem::take(&mut self.pin);
                            self.send(Command::Join(peer, pin))
                        }
                        if ui.button("取消").clicked() {
                            self.peer = None;
                            self.pin.clear()
                        }
                    });
                })
                .should_close()
        {
            self.peer = None;
            self.pin.clear()
        }
        if let Some((id, name)) = &mut self.rename {
            let mut save = false;
            let mut cancel = false;
            let modal = Modal::new(Id::new("rename"))
                .frame(panel())
                .show(ctx, |ui| {
                    ui.set_width(330.);
                    let label = ui.label("修改设备名称");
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
        if let Some((question, _)) = &self.confirm {
            let question = *question;
            if Modal::new(Id::new("confirm"))
                .frame(panel())
                .show(ctx, |ui| {
                    title(ui, question);
                    ui.horizontal(|ui| {
                        if ui.button("取消").clicked() {
                            self.confirm = None
                        }
                        if action(ui, "确认", true)
                            && let Some((_, cmd)) = self.confirm.take()
                        {
                            self.send(cmd)
                        }
                    });
                })
                .should_close()
            {
                self.confirm = None
            }
        }
    }
}
impl eframe::App for App {
    fn clear_color(&self, _: &Visuals) -> [f32; 4] {
        Rgba::from(BG).to_array()
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if self.server.exit.is_cancelled() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        while let Ok(update) = self.rx.try_recv() {
            match update {
                Update::State(s, remote) => {
                    if self.state["generation"] != s["generation"] {
                        if self.state["connected"] == true || self.state["pin"].is_string() {
                            self.message.clear();
                            self.draft.queue.clear();
                            self.draft.sending = None;
                            self.draft.loading = None;
                            self.draft.picker = None;
                        }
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
                    if self.state["connected"] != s["connected"]
                        || items(&self.state["devices"]).len() != items(&s["devices"]).len()
                    {
                        self.invite_open = false;
                    }
                    self.state = s;
                    self.remote = remote;
                }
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
        let modal = self.rename.is_some()
            || self.confirm.is_some()
            || self.peer.is_some()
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
                        if button(
                            ui,
                            Icon::Globe,
                            if self.remote.is_some() {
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
                            self.tell("无法打开默认浏览器")
                        }
                        let (status, tint) = if s["connected"] == true {
                            (format!("已连接 {} 台", items(&s["devices"]).len()), MINT)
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
        TopBottomPanel::bottom("status")
            .exact_height(42.)
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(24, 5)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if self.busy {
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
                                    .id_salt("network-scroll")
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        if s.is_null() {
                                            ui.spinner();
                                        } else {
                                            self.connection(ui, &s)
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
                                    .id_salt("files-scroll")
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| self.sharing(ui, &s));
                            });
                        });
                    });
                });
            });
        self.dialogs(ctx);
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
