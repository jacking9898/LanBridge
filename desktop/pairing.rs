//! One native text editor handles the six slots, including keyboard navigation,
//! selection, undo, and paste. First use and certificate changes require explicit confirmation.
use crate::{lan::Peer, theme::*};
use eframe::egui::{Frame, text::CCursor, *};
use std::{any::TypeId, ops::Range};

const WIDTH: f32 = 396.;
const HEIGHT: f32 = 58.;
const FIELD: &str = "desktop-pair-code";

#[derive(Default)]
struct Code {
    digits: String,
    invalid: bool,
}
impl TextBuffer for Code {
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        &self.digits
    }
    fn type_id(&self) -> TypeId {
        TypeId::of::<Self>()
    }
    fn delete_char_range(&mut self, range: Range<usize>) {
        self.invalid = false;
        self.digits.delete_char_range(range);
    }
    fn insert_text(&mut self, text: &str, index: usize) -> usize {
        if !text.bytes().all(|b| b.is_ascii_digit()) || self.digits.len() + text.len() > 6 {
            self.invalid = true;
            return 0;
        }
        self.invalid = false;
        self.digits.insert_text(text, index)
    }
    fn insert_text_at(&mut self, cursor: &mut CCursor, text: &str, _: usize) {
        let compact: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .take(7)
            .collect();
        if compact.len() == 6 && compact.bytes().all(|b| b.is_ascii_digit()) {
            self.digits.clear();
            cursor.index = 0;
        }
        cursor.index += self.insert_text(&compact, cursor.index);
    }
}

fn slot_x(i: usize) -> f32 {
    28. + 65. * i as f32 + if i >= 3 { 15. } else { 0. }
}

fn code_field(ui: &mut Ui, code: &mut Code, label: Id, focus: bool) -> bool {
    let id = Id::new(FIELD);
    if focus {
        ui.memory_mut(|m| m.request_focus(id));
    }
    let font = FontId::monospace(27.);
    // Make the editor's hit testing use the same positions as the painted cells.
    let mut layout = |ui: &Ui, text: &dyn TextBuffer, _: f32| {
        let mut job = text::LayoutJob::default();
        let advance = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let mut left = 0.;
        for (i, ch) in text.as_str().chars().enumerate() {
            let x = slot_x(i) - advance / 2.;
            job.append(
                &ch.to_string(),
                x - left,
                TextFormat::simple(font.clone(), Color32::TRANSPARENT),
            );
            left = x + advance;
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let output = ui
        .scope(|ui| {
            ui.visuals_mut().selection.bg_fill = Color32::TRANSPARENT;
            ui.visuals_mut().text_cursor.stroke = Stroke::NONE;
            TextEdit::singleline(code)
                .id(id)
                .frame(false)
                .margin(0)
                .desired_width(WIDTH)
                .min_size(vec2(WIDTH, HEIGHT))
                .font(font.clone())
                .vertical_align(Align::Center)
                .layouter(&mut layout)
                .show(ui)
        })
        .inner;
    let res = output.response.labelled_by(label);
    let focused = res.has_focus();
    let range = output
        .state
        .cursor
        .char_range()
        .unwrap_or_else(|| text::CCursorRange::one(CCursor::new(code.digits.len())));
    let selected = range.as_sorted_char_range();
    let p = ui.painter();
    let center = res.rect.center();
    p.line_segment(
        [center - vec2(4., 0.), center + vec2(4., 0.)],
        Stroke::new(2., MUTED),
    );
    for i in 0..6 {
        let mid = pos2(res.rect.left() + slot_x(i), center.y);
        let rect = Rect::from_center_size(mid, vec2(56., HEIGHT));
        let hot = focused
            && (selected.contains(&i) || selected.is_empty() && range.primary.index.min(5) == i);
        let filled = i < code.digits.len();
        let bg = if focused && selected.contains(&i) {
            rgb(32, 77, 120)
        } else if hot {
            rgb(14, 40, 61)
        } else if filled {
            rgb(21, 39, 64)
        } else {
            BG
        };
        let border = if code.invalid {
            RED
        } else if hot {
            ICE
        } else if filled {
            rgb(54, 91, 132)
        } else {
            rgb(52, 71, 99)
        };
        if hot {
            p.rect_filled(rect.expand(3.), 13., ICE.gamma_multiply(0.09));
        }
        p.rect(
            rect,
            10.,
            bg,
            Stroke::new(if hot { 1.7 } else { 1. }, border),
            StrokeKind::Inside,
        );
        if let Some(&digit) = code.digits.as_bytes().get(i) {
            p.text(mid, Align2::CENTER_CENTER, digit as char, font.clone(), INK);
        } else if !hot {
            p.circle_filled(mid, 2.4, rgb(66, 87, 114));
        }
        if hot && selected.is_empty() {
            let x = if !filled {
                0.
            } else if range.primary.index > i {
                12.
            } else {
                -12.
            };
            p.line_segment(
                [mid + vec2(x, -11.), mid + vec2(x, 11.)],
                Stroke::new(1.6, ICE),
            );
        }
    }
    let enter = res.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    if enter {
        res.request_focus();
    }
    enter
}

pub struct Pairing {
    peer: Peer,
    code: Code,
    verified: bool,
    pub check: crate::trust::Check,
    first: bool,
}
pub enum Decision {
    Pending,
    Cancel,
    Connect(Peer, String),
}

impl Pairing {
    pub fn new(peer: Peer, check: crate::trust::Check) -> Self {
        Self {
            peer,
            code: Code::default(),
            verified: check.known(),
            check,
            first: true,
        }
    }
    pub fn show(&mut self, ctx: &Context) -> Decision {
        let mut apply = false;
        let mut refocus = false;
        let mut cancel = false;
        let modal = Modal::new(Id::new("peer"))
            .backdrop_color(Color32::from_black_alpha(138))
            .frame(
                panel()
                    .corner_radius(19.)
                    .inner_margin(24)
                    .stroke(Stroke::new(1., rgb(54, 78, 108)))
                    .shadow(epaint::Shadow {
                        offset: [0, 14],
                        blur: 36,
                        spread: 0,
                        color: Color32::from_black_alpha(92),
                    }),
            )
            .show(ctx, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = vec2(12., 12.);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(46., 46.), Sense::hover());
                    ui.painter().rect(
                        r,
                        13.,
                        rgb(15, 45, 69),
                        Stroke::new(1., rgb(30, 78, 105)),
                        StrokeKind::Inside,
                    );
                    glyph(ui.painter(), r.center(), Icon::Screen, ICE);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.;
                        ui.label(
                            RichText::new(format!("连接 {}", self.peer.platform))
                                .size(21.)
                                .strong(),
                        );
                        ui.label(mono(self.peer.addr.ip().to_string()).color(MUTED).size(14.));
                    });
                });
                ui.add_space(3.);
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 12))
                    .corner_radius(12.)
                    .fill(rgb(20, 35, 56))
                    .stroke(Stroke::new(1., LINE))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.check.changed() {
                            ui.colored_label(
                                Color32::from_rgb(255, 165, 99),
                                "主机证书已变化，请重新核对。无法确认时请取消。",
                            );
                            hint(
                                ui,
                                format!(
                                    "上次指纹  {}",
                                    &self.check.previous.as_ref().unwrap()[..12]
                                ),
                            );
                        }
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 5.;
                                hint(
                                    ui,
                                    if self.check.known() {
                                        "主机证书 · 指纹前 12 位"
                                    } else {
                                        "核对主机证书指纹 · 前 12 位"
                                    },
                                );
                                let fp = self.peer.fingerprint();
                                ui.label(
                                    mono(format!("{} {} {}", &fp[..4], &fp[4..8], &fp[8..12]))
                                        .size(20.),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if self.check.known() {
                                    ui.colored_label(MINT, "已自动验证");
                                } else if verify(ui, &mut self.verified).changed() && self.verified
                                {
                                    refocus = true;
                                }
                            });
                        });
                    });
                ui.add_space(2.);
                let label = ui
                    .horizontal(|ui| {
                        let label = ui.label(RichText::new("6 位配对码").size(15.).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.code.invalid {
                                ui.colored_label(RED, "请输入 6 位数字");
                            } else if self.code.digits.len() == 6 && !self.verified {
                                ui.colored_label(ICE, "请先确认指纹一致");
                            } else {
                                hint(
                                    ui,
                                    if cfg!(target_os = "macos") {
                                        "⌘ V  粘贴"
                                    } else {
                                        "Ctrl + V  粘贴"
                                    },
                                );
                            }
                        });
                        label.id
                    })
                    .inner;
                let enter = code_field(ui, &mut self.code, label, self.first);
                self.first = ui.is_sizing_pass();
                if refocus {
                    ui.memory_mut(|m| m.request_focus(Id::new(FIELD)));
                }
                ui.add_space(6.);
                let ready = self.verified && !self.code.invalid && self.code.digits.len() == 6;
                ui.horizontal(|ui| {
                    cancel = ui
                        .add_sized(
                            [106., 44.],
                            Button::new("取消").fill(RAISED).corner_radius(10.),
                        )
                        .clicked();
                    apply = ui
                        .add_enabled(
                            ready,
                            Button::new(RichText::new("申请连接").strong().color(Color32::WHITE))
                                .min_size(vec2(278., 44.))
                                .fill(BLUE)
                                .corner_radius(10.),
                        )
                        .clicked()
                        || (ready && enter);
                });
            });
        if cancel || modal.should_close() || apply {
            let id = Id::new(FIELD);
            ctx.memory_mut(|m| m.surrender_focus(id));
            text_edit::TextEditState::default().store(ctx, id);
            if apply {
                Decision::Connect(self.peer.clone(), std::mem::take(&mut self.code.digits))
            } else {
                Decision::Cancel
            }
        } else {
            Decision::Pending
        }
    }
}

fn verify(ui: &mut Ui, checked: &mut bool) -> Response {
    let (r, mut response) = ui.allocate_exact_size(vec2(118., 38.), Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *checked, "指纹一致")
    });
    let hot = response.has_focus() || response.hovered();
    let accent = if *checked {
        MINT
    } else if hot {
        ICE
    } else {
        MUTED
    };
    let p = ui.painter();
    p.rect(
        r,
        9.,
        if *checked { rgb(13, 55, 54) } else { PANEL },
        Stroke::new(
            if response.has_focus() { 2. } else { 1. },
            if hot || *checked {
                accent
            } else {
                rgb(66, 90, 120)
            },
        ),
        StrokeKind::Inside,
    );
    let tick = pos2(r.left() + 21., r.center().y);
    if *checked {
        glyph(p, tick, Icon::Check, MINT);
    } else {
        p.rect_stroke(
            Rect::from_center_size(tick, Vec2::splat(14.)),
            4.,
            Stroke::new(1.4, accent),
            StrokeKind::Inside,
        );
    }
    p.text(
        r.center() + vec2(11., 0.),
        Align2::CENTER_CENTER,
        "指纹一致",
        FontId::proportional(15.),
        if *checked { MINT } else { INK },
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }
    #[test]
    fn keyboard_paste_verification_and_cancel() {
        let ctx = Context::default();
        crate::theme::style(&ctx);
        let peer = Peer {
            platform: "Windows",
            addr: "127.0.0.1:4567".parse().unwrap(),
            root: vec![9; 512],
        };
        let mut store = crate::trust::Store::new(true);
        let mut dialog = Pairing::new(peer.clone(), store.peer(&peer).unwrap());
        let frame = |d: &mut Pairing, events: Vec<Event>| {
            let mut result = Decision::Pending;
            let out = ctx.run(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(840., 620.))),
                    ..Default::default()
                },
                |ctx| result = d.show(ctx),
            );
            (out, result)
        };
        for _ in 0..4 {
            frame(&mut dialog, vec![]);
        }
        assert!(ctx.memory(|m| m.has_focus(Id::new(FIELD))));
        frame(&mut dialog, vec![Event::Text("02".into())]);
        assert_eq!(dialog.code.digits, "02");
        frame(&mut dialog, vec![Event::Paste("05a".into())]);
        assert!(dialog.code.invalid);
        assert_eq!(dialog.code.digits, "02");
        frame(&mut dialog, vec![Event::Paste("012 345".into())]);
        assert_eq!(dialog.code.digits, "012345");
        frame(&mut dialog, vec![key(Key::Backspace)]);
        assert_eq!(dialog.code.digits, "01234");
        frame(&mut dialog, vec![Event::Text("9".into())]);
        let (out, decision) = frame(&mut dialog, vec![key(Key::Enter)]);
        assert!(matches!(decision, Decision::Pending));
        assert!(!dialog.verified);
        let position = out
            .shapes
            .iter()
            .find_map(|s| {
                if let Shape::Text(t) = &s.shape
                    && t.galley.text() == "指纹一致"
                {
                    let center = t.pos + t.galley.size() / 2.;
                    assert!(s.clip_rect.contains(center));
                    return Some(center);
                }
                None
            })
            .expect("missing fingerprint confirmation");
        for pressed in [true, false] {
            frame(
                &mut dialog,
                vec![
                    Event::PointerMoved(position),
                    Event::PointerButton {
                        pos: position,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(dialog.verified);
        assert!(ctx.memory(|m| m.has_focus(Id::new(FIELD))));
        assert!(
            matches!(frame(&mut dialog,vec![key(Key::Enter)]).1, Decision::Connect(_,pin) if pin=="012349")
        );
        let mut next = Pairing::new(peer.clone(), store.peer(&peer).unwrap());
        for _ in 0..3 {
            frame(&mut next, vec![]);
        }
        assert!(next.code.digits.is_empty() && !next.verified);
        assert!(matches!(
            frame(&mut next, vec![key(Key::Escape)]).1,
            Decision::Cancel
        ));
        store.commit(&next.check).unwrap();
        let mut moved = peer;
        moved.addr.set_port(9876);
        let known = Pairing::new(moved.clone(), store.peer(&moved).unwrap());
        assert!(known.verified && known.code.digits.is_empty());
        moved.root[0] ^= 1;
        let mut changed = Pairing::new(moved.clone(), store.peer(&moved).unwrap());
        assert!(changed.check.changed() && !changed.verified);
        frame(&mut changed, vec![]);
        frame(&mut changed, vec![Event::Paste("012349".into())]);
        assert!(matches!(
            frame(&mut changed, vec![key(Key::Enter)]).1,
            Decision::Pending
        ));
    }
}
