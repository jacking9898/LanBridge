use eframe::egui::*;
pub const BG: Color32 = rgb(10, 15, 26);
pub const PANEL: Color32 = rgb(16, 24, 40);
pub const RAISED: Color32 = rgb(24, 36, 57);
pub const LINE: Color32 = rgb(40, 55, 78);
pub const INK: Color32 = rgb(233, 241, 255);
pub const MUTED: Color32 = rgb(152, 173, 202);
pub const ICE: Color32 = rgb(99, 216, 255);
pub const BLUE: Color32 = rgb(54, 101, 229);
pub const MINT: Color32 = rgb(83, 226, 187);
pub const RED: Color32 = rgb(255, 134, 145);
pub const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}
pub fn title(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).size(19.).color(INK).strong());
}
pub fn hint(ui: &mut Ui, s: impl Into<String>) {
    ui.label(RichText::new(s).size(13.).color(MUTED));
}
pub fn mono(s: impl Into<String>) -> RichText {
    RichText::new(s).monospace().size(13.).color(ICE)
}
pub fn panel() -> Frame {
    Frame::new()
        .fill(PANEL)
        .inner_margin(18)
        .stroke(Stroke::new(1., LINE))
        .corner_radius(13.)
}
pub fn tag(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new()
        .fill(color.gamma_multiply(0.09))
        .inner_margin(Margin::symmetric(9, 4))
        .corner_radius(6.)
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(color).size(13.));
        });
}
pub fn style(ctx: &Context) {
    ctx.set_visuals(Visuals::dark());
    ctx.style_mut(|s| {
        let v = &mut s.visuals;
        v.override_text_color = Some(INK);
        v.selection.bg_fill = rgb(42, 81, 154);
        v.selection.stroke = Stroke::new(1.5, ICE);
        v.hyperlink_color = ICE;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.extreme_bg_color = rgb(10, 17, 31);
        v.window_stroke = Stroke::new(1., LINE);
        for (w, fill, line) in [
            (&mut v.widgets.noninteractive, PANEL, LINE),
            (&mut v.widgets.inactive, RAISED, LINE),
            (&mut v.widgets.hovered, rgb(34, 53, 82), ICE),
            (&mut v.widgets.active, rgb(31, 68, 103), ICE),
            (&mut v.widgets.open, rgb(24, 53, 81), ICE),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1., line);
            w.fg_stroke = Stroke::new(1.4, INK);
            w.corner_radius = CornerRadius::same(7);
            w.expansion = 0.;
        }
        s.spacing.item_spacing = vec2(10., 10.);
        s.spacing.button_padding = vec2(11., 7.);
        s.spacing.interact_size.y = 34.;
        for (key, size) in [
            (TextStyle::Body, 15.),
            (TextStyle::Button, 15.),
            (TextStyle::Heading, 21.),
        ] {
            s.text_styles.insert(key, FontId::proportional(size));
        }
    });
}
#[derive(Clone, Copy)]
pub enum Icon {
    Folder,
    Globe,
    Network,
    Nodes,
    Send,
    Text,
    File,
    Photo,
    Screen,
    Refresh,
    Plus,
    Check,
    Close,
    Phone,
    Back,
    Download,
    Undo,
    Copy,
    Upload,
}
pub fn glyph(p: &Painter, center: Pos2, icon: Icon, c: Color32) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let stroke = Stroke::new(1.55, c);
    let line = |coords: &[(f32, f32)]| {
        p.add(Shape::line(
            coords.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    let rect = |w: f32, h: f32, dy: f32| {
        p.rect_stroke(
            Rect::from_center_size(at(0., dy), vec2(w, h)),
            2.,
            stroke,
            StrokeKind::Middle,
        );
    };
    match icon {
        Icon::Folder => {
            line(&[
                (-8., -5.),
                (-7., -6.),
                (-2., -6.),
                (0., -4.),
                (7., -4.),
                (8., -3.),
                (8., 6.),
                (-8., 6.),
                (-8., -5.),
            ]);
            line(&[(-8., -1.), (8., -1.)])
        }
        Icon::Globe => {
            p.circle_stroke(center, 8., stroke);
            p.add(Shape::ellipse_stroke(center, vec2(3.6, 8.), stroke));
            line(&[(-8., 0.), (8., 0.)])
        }
        Icon::Network => {
            for r in [5., 10.] {
                line(
                    &(0..=20)
                        .map(|i| {
                            let t = (i as f32 - 10.) * 0.087;
                            (t.sin() * r, 5. - t.cos() * r)
                        })
                        .collect::<Vec<_>>(),
                );
            }
            p.circle_filled(at(0., 5.), 1.7, c);
        }
        Icon::Nodes => {
            let pts = [at(0., -6.), at(-6., 5.), at(6., 5.)];
            for i in 0..3 {
                let a = pts[i];
                let b = pts[(i + 1) % 3];
                p.line_segment([a.lerp(b, 0.2), a.lerp(b, 0.8)], stroke);
                p.circle_stroke(a, 2.5, stroke);
            }
        }
        Icon::Send => {
            line(&[(-8., -7.), (8., 0.), (-8., 7.), (-5., 0.), (-8., -7.)]);
            line(&[(-5., 0.), (2., 0.)])
        }
        Icon::Text => {
            line(&[(-7., -3.), (-7., -6.), (7., -6.), (7., -3.)]);
            line(&[(0., -6.), (0., 7.)]);
            line(&[(-3., 7.), (3., 7.)])
        }
        Icon::File => {
            line(&[
                (-6., -8.),
                (2., -8.),
                (6., -4.),
                (6., 8.),
                (-6., 8.),
                (-6., -8.),
            ]);
            line(&[(2., -8.), (2., -4.), (6., -4.)]);
            line(&[(-3., 0.), (3., 0.)]);
            line(&[(-3., 4.), (1., 4.)])
        }
        Icon::Photo => {
            rect(16., 14., 0.);
            p.circle_filled(at(-3., -2.), 1.5, c);
            line(&[(-7., 5.), (-2., 1.), (0., 3.), (4., -1.), (8., 3.)])
        }
        Icon::Screen => {
            rect(16., 11., -2.);
            line(&[(0., 4.), (0., 7.)]);
            line(&[(-5., 7.), (5., 7.)])
        }
        Icon::Phone => {
            rect(10., 16., 0.);
            line(&[(-2., 5.), (2., 5.)])
        }
        Icon::Refresh => {
            line(
                &(0..=32)
                    .map(|i| {
                        let t = i as f32 * 0.16;
                        (t.cos() * 7., t.sin() * 7.)
                    })
                    .collect::<Vec<_>>(),
            );
            line(&[(0., -10.), (4., -6.), (-1., -4.)])
        }
        Icon::Plus => {
            line(&[(-6., 0.), (6., 0.)]);
            line(&[(0., -6.), (0., 6.)])
        }
        Icon::Close => {
            line(&[(-5., -5.), (5., 5.)]);
            line(&[(-5., 5.), (5., -5.)])
        }
        Icon::Check => line(&[(-6., 0.), (-2., 5.), (7., -5.)]),
        Icon::Back => line(&[(3., -6.), (-3., 0.), (3., 6.)]),
        Icon::Undo => {
            line(&[(-2., -7.), (-8., -2.), (-2., 3.)]);
            line(&[
                (-8., -2.),
                (2., -2.),
                (5., -1.),
                (7., 1.),
                (8., 4.),
                (8., 7.),
            ]);
        }
        Icon::Copy => {
            rect(11., 12., 2.);
            line(&[(-8., 3.), (-8., -8.), (2., -8.)]);
        }
        Icon::Upload => {
            line(&[(0., 4.), (0., -8.)]);
            line(&[(-5., -3.), (0., -8.), (5., -3.)]);
            line(&[(-8., 4.), (-8., 8.), (8., 8.), (8., 4.)]);
        }
        Icon::Download => {
            line(&[(0., -7.), (0., 3.)]);
            line(&[(-4., -1.), (0., 3.), (4., -1.)]);
            line(&[(-7., 3.), (-7., 7.), (7., 7.), (7., 3.)])
        }
    }
}
pub fn icon(ui: &mut Ui, kind: Icon, c: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(20.), Sense::hover());
    glyph(ui.painter(), r.center(), kind, c)
}
pub fn button(ui: &mut Ui, kind: Icon, text: &str, primary: bool, width: f32) -> Response {
    let font = FontId::proportional(15.);
    let label = ui.painter().layout_no_wrap(text.to_owned(), font, INK);
    let w = label.size().x + 27.;
    let (r, res) = ui.allocate_exact_size(vec2(width.max(w + 28.), 38.), Sense::click());
    res.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));
    let hot = res.hovered() || res.has_focus();
    let fill = match (primary, hot) {
        (true, true) => rgb(69, 119, 248),
        (true, false) => BLUE,
        (false, true) => rgb(35, 54, 81),
        _ => RAISED,
    };
    let p = ui.painter();
    p.rect_filled(r, 8., fill);
    p.rect_stroke(
        r,
        8.,
        Stroke::new(
            if res.has_focus() { 2. } else { 1. },
            if hot {
                ICE
            } else if primary {
                rgb(87, 137, 255)
            } else {
                rgb(52, 71, 99)
            },
        ),
        StrokeKind::Inside,
    );
    let left = r.center().x - w * 0.5;
    glyph(
        p,
        pos2(left + 9., r.center().y),
        kind,
        if primary { Color32::WHITE } else { ICE },
    );
    p.galley(
        pos2(left + 27., r.center().y - label.size().y * 0.5),
        label,
        INK,
    );
    res
}
pub fn action(ui: &mut Ui, text: &str, primary: bool) -> bool {
    ui.add(
        Button::new(RichText::new(text).color(if primary { Color32::WHITE } else { INK }))
            .fill(if primary { BLUE } else { RAISED }),
    )
    .clicked()
}
pub fn icon_button(ui: &mut Ui, kind: Icon, help: &str) -> bool {
    let (r, response) = ui.allocate_exact_size(Vec2::splat(30.), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), help));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(r, 6., RAISED);
        ui.painter()
            .rect_stroke(r, 6., Stroke::new(1., ICE), StrokeKind::Inside);
    }
    glyph(ui.painter(), r.center(), kind, MUTED);
    response.on_hover_text(help).clicked()
}
pub fn brand(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(40.), Sense::hover());
    let p = ui.painter();
    let c = r.center();
    for d in [1., -1.] {
        let pts = [
            (-17., -3.),
            (-10., -12.),
            (4., -12.),
            (1., -17.),
            (17., -8.),
            (4., 0.),
            (6., -5.),
            (-9., -5.),
            (-14., 1.),
        ];
        let color = if d > 0. { ICE } else { rgb(74, 126, 250) };
        for (a, b, end) in [
            (0, 1, 7),
            (0, 7, 8),
            (1, 2, 6),
            (1, 6, 7),
            (3, 4, 5),
            (2, 3, 6),
            (3, 5, 6),
        ] {
            p.add(Shape::convex_polygon(
                [a, b, end]
                    .iter()
                    .map(|&i| c + vec2(pts[i].0, pts[i].1) * d)
                    .collect(),
                color,
                Stroke::new(0.5, color),
            ));
        }
    }
    ui.label(RichText::new("近传").size(23.).strong().color(INK));
    ui.label(RichText::new("LanBridge").size(19.).color(INK));
}
pub fn discovery_switch(ui: &mut Ui, enabled: &mut bool) -> Response {
    let (r, mut res) = ui.allocate_exact_size(vec2(107., 34.), Sense::click());
    if res.clicked() {
        *enabled = !*enabled;
        res.mark_changed();
    }
    res.widget_info(|| {
        WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *enabled, "自动发现")
    });
    let t = ui.ctx().animate_bool_with_time(res.id, *enabled, 0.14);
    let p = ui.painter();
    let track = Rect::from_center_size(pos2(r.right() - 20., r.center().y), vec2(40., 22.));
    let on = if res.hovered() {
        rgb(100, 238, 214)
    } else {
        rgb(54, 220, 193)
    };
    let off = if res.hovered() {
        rgb(86, 111, 144)
    } else {
        rgb(60, 80, 107)
    };
    p.rect_filled(track, 11., if *enabled { on } else { off });
    let knob = pos2(track.left() + 11. + 18. * t, track.center().y);
    p.circle_filled(knob, 8., if *enabled { rgb(7, 40, 50) } else { INK });
    p.text(
        pos2(r.left(), r.center().y),
        Align2::LEFT_CENTER,
        "自动发现",
        FontId::proportional(14.),
        if *enabled { INK } else { MUTED },
    );
    if res.has_focus() {
        p.rect_stroke(r.expand(2.), 10., Stroke::new(1.5, ICE), StrokeKind::Inside);
    }
    res.on_hover_cursor(CursorIcon::PointingHand)
}
pub fn radar(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 110.), Sense::hover());
    let p = ui.painter();
    let c = r.center();
    for k in 1..=3 {
        p.circle_stroke(c, 16. * k as f32, Stroke::new(1., rgb(40, 68, 99)));
    }
    for i in 0..50 {
        let a = (i as f32 - 52.) * 0.028;
        p.line_segment(
            [c, c + Vec2::angled(a) * 48.],
            Stroke::new(
                1.45,
                Color32::from_rgba_unmultiplied(48, 170, 255, (i as u8) * 2),
            ),
        );
    }
    p.line_segment([c, c + vec2(48., -3.)], Stroke::new(1., ICE));
    for d in [vec2(0., 0.), vec2(-25., 15.), vec2(26., -19.)] {
        p.circle_filled(c + d, 6., Color32::from_rgba_unmultiplied(75, 208, 252, 26));
        p.circle_filled(c + d, 2.4, ICE);
    }
}
pub fn portal(ui: &mut Ui, hover: bool) -> Response {
    let (r, res) = ui.allocate_exact_size(vec2(ui.available_width(), 142.), Sense::click());
    res.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "选择文件"));
    let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    let c = r.center() + vec2(0., -3.);
    let glow = if hover || res.hovered() { 1.35 } else { 1. };
    for i in (1..=32).rev() {
        p.add(Shape::ellipse_filled(
            c,
            vec2(i as f32 * 6.5, i as f32 * 2.08),
            Color32::from_rgba_unmultiplied(31, 103, 255, (6. * glow) as u8),
        ));
    }
    for d in [-1., 1.] {
        for i in 0..11 {
            let path = (0..=70)
                .map(|x| {
                    let t = x as f32 / 70.;
                    c + vec2(
                        d * t * r.width() / 2.,
                        23. + i as f32 * 2.3
                            - (t * 5.3 + i as f32 * 0.08).sin() * 13. * t
                            - 22. * t,
                    )
                })
                .collect();
            p.add(Shape::line(
                path,
                Stroke::new(0.8, Color32::from_rgba_unmultiplied(64, 151, 255, 65)),
            ));
        }
        for (x, y) in [
            (87., -21.),
            (137., -8.),
            (99., 38.),
            (180., -27.),
            (63., -38.),
        ] {
            p.circle_filled(c + vec2(x * d, y), 1.5, rgb(77, 162, 235));
        }
    }
    let poly = |points: &[(f32, f32)], fill, line| {
        p.add(Shape::convex_polygon(
            points.iter().map(|&(x, y)| c + vec2(x, y)).collect(),
            fill,
            Stroke::new(1.2, line),
        ));
    };
    for (off, col) in [(13., rgb(35, 79, 173)), (6., rgb(52, 123, 229)), (0., ICE)] {
        poly(
            &[
                (-62., 26. + off),
                (0., 4. + off),
                (62., 26. + off),
                (0., 48. + off),
            ],
            rgb(21, 58, 120),
            col,
        );
    }
    for (x, y) in [(-39., 18.), (39., 18.), (-23., -9.), (23., -12.)] {
        p.line_segment(
            [c + vec2(x, y), c + vec2(x, y - 28.)],
            Stroke::new(1., rgb(53, 144, 244)),
        );
    }
    poly(
        &[(-35., -33.), (-11., -33.), (-2., -24.), (-35., -22.)],
        ICE,
        ICE,
    );
    poly(
        &[(-35., -24.), (32., -24.), (32., 19.), (-35., 19.)],
        rgb(62, 138, 255),
        ICE,
    );
    poly(
        &[(-30., -18.), (36., -18.), (32., 15.), (-30., 15.)],
        rgb(183, 224, 255),
        ICE,
    );
    poly(
        &[(-35., 19.), (-26., -12.), (42., -12.), (33., 19.)],
        rgb(41, 91, 212),
        ICE,
    );
    for i in 0..3 {
        p.line_segment(
            [
                c + vec2(-15., 6. + i as f32 * 3.),
                c + vec2(0. - i as f32 * 3., 6. + i as f32 * 3.),
            ],
            Stroke::new(1., ICE),
        );
    }
    let arrow = [
        (-3., -24.),
        (-3., -43.),
        (-11., -43.),
        (0., -55.),
        (11., -43.),
        (3., -43.),
        (3., -24.),
    ];
    p.add(Shape::convex_polygon(
        arrow[2..=4].iter().map(|&(x, y)| c + vec2(x, y)).collect(),
        INK,
        Stroke::NONE,
    ));
    p.rect_filled(
        Rect::from_center_size(c + vec2(0., -34.), vec2(6., 21.)),
        1.,
        INK,
    );
    res.on_hover_cursor(CursorIcon::PointingHand)
}
