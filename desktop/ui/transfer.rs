use super::*;
use std::sync::atomic::Ordering;

const ROSE: Color32 = rgb(255, 154, 166);

pub(super) fn item_action(ui: &mut Ui, kind: Icon, text: &str) -> bool {
    let undo = matches!(kind, Icon::Undo);
    let color = if undo { ROSE } else { ICE };
    let label = ui
        .painter()
        .layout_no_wrap(text.into(), FontId::proportional(14.), color);
    let (rect, res) = ui.allocate_exact_size(vec2(label.size().x + 46., 35.), Sense::click());
    res.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));
    let hot = res.hovered() || res.has_focus();
    let p = ui.painter();
    p.rect(
        rect,
        9.,
        color.gamma_multiply(if hot { 0.15 } else { 0.055 }),
        Stroke::new(
            if res.has_focus() { 2. } else { 1. },
            if hot {
                color
            } else {
                color.gamma_multiply(0.24)
            },
        ),
        StrokeKind::Inside,
    );
    glyph(p, pos2(rect.left() + 18., rect.center().y), kind, color);
    p.galley(
        pos2(rect.left() + 33., rect.center().y - label.size().y / 2.),
        label,
        color,
    );
    res.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

impl Workspace {
    pub(super) fn confirmation(&mut self, ctx: &Context, s: &Value) {
        let Some((question, cmd)) = &self.confirm else {
            return;
        };
        let (title, description, verb, item) = match cmd {
            Command::Act("remove", id) => {
                let Some(item) = items(&s["items"])
                    .iter()
                    .find(|i| i["id"] == *id && i["mine"] == true)
                else {
                    self.confirm = None;
                    return;
                };
                (
                    if item["text"].is_string() {
                        "撤回文字"
                    } else {
                        "撤回文件"
                    },
                    "撤回后，共享区内所有设备都将看不到这条内容。已保存的副本会保留。",
                    "确认撤回",
                    Some(item),
                )
            }
            Command::Act("off", _) => (
                "结束共享",
                "所有设备将断开连接，共享区会被清空。请先保存需要的内容。",
                "结束共享",
                None,
            ),
            Command::Act("kick", _) => (
                "断开设备",
                "该设备发送的内容将从共享区移除。已保存的副本会保留。",
                "断开设备",
                None,
            ),
            _ => ("断开本机", *question, "断开连接", None),
        };
        let mut cancel = false;
        let mut accept = false;
        let modal = Modal::new(Id::new("confirm"))
            .backdrop_color(Color32::from_black_alpha(132))
            .frame(
                panel()
                    .inner_margin(24)
                    .corner_radius(18.)
                    .stroke(Stroke::new(1., rgb(54, 78, 108)))
                    .shadow(epaint::Shadow {
                        offset: [0, 14],
                        blur: 34,
                        spread: 0,
                        color: Color32::from_black_alpha(85),
                    }),
            )
            .show(ctx, |ui| {
                ui.set_width(374.);
                ui.spacing_mut().item_spacing = vec2(12., 16.);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(40.), Sense::hover());
                    ui.painter().rect(
                        r,
                        12.,
                        rgb(54, 32, 48),
                        Stroke::new(1., rgb(97, 51, 70)),
                        StrokeKind::Inside,
                    );
                    glyph(
                        ui.painter(),
                        r.center(),
                        if item.is_some() {
                            Icon::Undo
                        } else {
                            Icon::Close
                        },
                        ROSE,
                    );
                    ui.label(RichText::new(title).size(21.).strong());
                });
                if let Some(item) = item {
                    Frame::new()
                        .fill(BG)
                        .stroke(Stroke::new(1., LINE))
                        .corner_radius(11.)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let name = value(&item["name"]);
                                file_icon(ui, name, 38.);
                                ui.vertical(|ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 3.;
                                    let text = item["text"].as_str().unwrap_or(name);
                                    ui.add(Label::new(RichText::new(text).strong()).truncate())
                                        .on_hover_text(text.chars().take(240).collect::<String>());
                                    hint(
                                        ui,
                                        format!(
                                            "我发送的  ·  {}",
                                            size(item["size"].as_u64().unwrap_or_default())
                                        ),
                                    );
                                });
                            });
                        });
                }
                ui.label(
                    RichText::new(description)
                        .size(14.)
                        .color(MUTED)
                        .line_height(Some(22.)),
                );
                ui.horizontal(|ui| {
                    cancel = ui
                        .add_sized(
                            [133., 43.],
                            Button::new("取消").corner_radius(10.).fill(RAISED),
                        )
                        .clicked();
                    accept = ui
                        .add_sized(
                            [229., 43.],
                            Button::new(RichText::new(verb).color(rgb(45, 12, 28)).strong())
                                .fill(ROSE)
                                .corner_radius(10.),
                        )
                        .clicked();
                });
            });
        if cancel || modal.should_close() {
            self.confirm = None;
        } else if accept && let Some((_, cmd)) = self.confirm.take() {
            self.send(cmd);
        }
    }

    pub(super) fn transfers(&mut self, ctx: &Context, state: &Value) {
        if self
            .transfer
            .as_ref()
            .is_some_and(|(p, at)| p.finished && at.elapsed().as_secs() >= 4)
        {
            self.transfer = None;
        }
        let incoming = items(&state["incoming"]);
        if self.transfer.is_none() && incoming.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(120));
        TopBottomPanel::bottom("transfers")
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(24, 10))
                    .stroke(Stroke::new(1., LINE)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(10., 6.);
                if let Some((p, at)) = &self.transfer {
                    let speed = if !p.finished && at.elapsed().as_secs() > 5 {
                        0.
                    } else {
                        p.speed
                    };
                    let title = if p.finished {
                        if p.saving { "已保存" } else { "已发送" }
                    } else if p.saving {
                        "正在保存"
                    } else {
                        "正在发送"
                    };
                    strip(ui, title, &p.name, p.bytes, p.total, speed, Some(p));
                }
                for src in incoming {
                    let name = format!("{}  ·  {}", value(&src["sender"]), value(&src["name"]));
                    strip(
                        ui,
                        "正在接收",
                        &name,
                        src["bytes"].as_u64().unwrap_or_default(),
                        src["total"].as_u64().unwrap_or_default(),
                        src["speed"].as_f64().unwrap_or_default(),
                        None,
                    );
                }
            });
    }
}

fn strip(
    ui: &mut Ui,
    title: &str,
    name: &str,
    bytes: u64,
    total: u64,
    speed: f64,
    local: Option<&client::Progress>,
) {
    let done = local.is_some_and(|p| p.finished);
    let retry = local.map_or(0, |p| p.retry);
    let tint = if done {
        MINT
    } else if retry > 0 {
        rgb(255, 198, 112)
    } else {
        ICE
    };
    let fraction = if done {
        1.
    } else {
        (bytes as f32 / total.max(1) as f32).min(0.999)
    };
    let remaining = total.saturating_sub(bytes);
    let rate = if speed >= 1e6 {
        format!("{:.1} MB/s", speed / 1e6)
    } else {
        format!("{:.0} KB/s", speed / 1e3)
    };
    let detail = if done {
        format!("平均 {rate}")
    } else if retry > 0 {
        format!("连接中断 · 正在重试 {retry}/8")
    } else if remaining == 0 {
        "正在确认".to_string()
    } else if speed > 0. {
        let secs = (remaining as f64 / speed).ceil() as u64;
        format!("{rate}   ·   还需约 {}:{:02}", secs / 60, secs % 60)
    } else {
        "等待数据…".to_owned()
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().interact_size.y = 28.;
        icon(
            ui,
            if done {
                Icon::Check
            } else if title == "正在发送" {
                Icon::Upload
            } else {
                Icon::Download
            },
            tint,
        );
        ui.label(RichText::new(title).size(14.).strong().color(tint));
        ui.add_sized(
            [ui.available_width() - 475., 26.],
            Label::new(name).halign(Align::Min).truncate(),
        )
        .on_hover_text(name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(p) = local.filter(|_| !done) {
                if p.cancel.load(Ordering::Relaxed) {
                    hint(ui, "取消中");
                } else if ui
                    .add_sized(
                        [56., 28.],
                        Button::new("取消").corner_radius(8.).fill(RAISED),
                    )
                    .clicked()
                {
                    p.cancel.store(true, Ordering::Relaxed);
                }
            }
            ui.label(
                mono(format!("{}%", (fraction * 100.) as u32))
                    .size(15.)
                    .color(tint),
            );
            hint(ui, format!("{} / {}", size(bytes), size(total)));
            ui.label(RichText::new(detail).size(13.).color(INK));
        });
    });
    ui.add(
        ProgressBar::new(fraction)
            .desired_height(5.)
            .fill(tint)
            .corner_radius(3.),
    );
}
