//! In-app picker. Directory reads happen off the paint thread, only after a user action.
use crate::{attachments::picture, theme::*, ui::size};
use eframe::egui::*;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};
struct Entry {
    path: PathBuf,
    name: String,
    folder: bool,
    len: u64,
}
pub struct Picker {
    pub folder: PathBuf,
    home: PathBuf,
    query: String,
    entries: Vec<Entry>,
    selected: Vec<PathBuf>,
    incoming: Option<Receiver<io::Result<Vec<Entry>>>>,
    error: bool,
    images: bool,
}
fn entries(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut files: Vec<_> = fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_file() && !meta.is_dir() {
                return None;
            }
            Some(Entry {
                path: e.path(),
                name,
                folder: meta.is_dir(),
                len: meta.len(),
            })
        })
        .collect();
    files.sort_by_cached_key(|e| (!e.folder, e.name.to_lowercase()));
    Ok(files)
}
impl Picker {
    pub fn new(last: Option<PathBuf>) -> Self {
        let home = std::env::home_dir().unwrap_or_default();
        let mut this = Self {
            folder: PathBuf::new(),
            home: home.clone(),
            query: String::new(),
            entries: vec![],
            selected: vec![],
            incoming: None,
            error: false,
            images: false,
        };
        this.navigate(last.unwrap_or(home));
        this
    }
    fn navigate(&mut self, folder: PathBuf) {
        self.folder = folder.clone();
        self.entries.clear();
        self.error = false;
        self.query.clear();
        let (tx, rx) = mpsc::channel();
        self.incoming = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(entries(&folder));
        });
    }
    pub fn show(&mut self, ctx: &Context) -> Option<Vec<PathBuf>> {
        if let Some(rx) = &self.incoming
            && let Ok(result) = rx.try_recv()
        {
            self.incoming = None;
            self.error = result.is_err();
            self.entries = result.unwrap_or_default()
        }
        let mut target = None;
        let mut done = None;
        let w = (ctx.content_rect().width() - 100.).min(806.);
        let h = (ctx.content_rect().height() - 260.).min(396.);
        let dialog = Modal::new(Id::new("file-picker"))
            .frame(panel())
            .backdrop_color(Color32::from_black_alpha(176))
            .show(ctx, |ui| {
                ui.set_width(w);
                ui.horizontal(|ui| {
                    icon(ui, Icon::Folder, ICE);
                    title(ui, "选择文件");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, Icon::Close, "取消选择") {
                            done = Some(vec![])
                        }
                        if ui.button("系统选择器").clicked()
                            && let Some(files) = rfd::FileDialog::new()
                                .set_directory(&self.folder)
                                .pick_files()
                        {
                            self.selected.extend(files);
                            done = Some(std::mem::take(&mut self.selected))
                        }
                    });
                });
                ui.separator();
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(120.);
                        hint(ui, "快速访问");
                        for (sub, name, kind) in [
                            ("", "个人目录", Icon::Folder),
                            ("Desktop", "桌面", Icon::Screen),
                            ("Downloads", "下载", Icon::Download),
                            ("Pictures", "图片", Icon::Photo),
                            ("Documents", "文稿", Icon::File),
                        ] {
                            let path = self.home.join(sub);
                            if ui
                                .add_sized(
                                    [120., 36.],
                                    Button::new(
                                        RichText::new(format!("      {name}"))
                                            .color(if path == self.folder { ICE } else { INK }),
                                    )
                                    .selected(path == self.folder)
                                    .frame_when_inactive(path == self.folder),
                                )
                                .clicked()
                            {
                                target = Some(path)
                            }
                            let rect = ui.min_rect();
                            glyph(
                                ui.painter(),
                                pos2(rect.left() + 20., rect.bottom() - 18.),
                                kind,
                                ICE,
                            );
                        }
                    });
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled_ui(self.folder.parent().is_some(), |ui| {
                                    icon_button(ui, Icon::Back, "上级目录")
                                })
                                .inner
                            {
                                target = self.folder.parent().map(Path::to_path_buf)
                            }
                            ui.add_sized(
                                [ui.available_width() - 220., 30.],
                                Label::new(
                                    RichText::new(self.folder.display().to_string()).size(14.),
                                )
                                .truncate(),
                            )
                            .on_hover_text(self.folder.display().to_string());
                            ui.add(
                                TextEdit::singleline(&mut self.query)
                                    .desired_width(182.)
                                    .hint_text("搜索当前目录"),
                            )
                            .on_hover_text("按文件名筛选当前目录");
                        });
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.images, false, "全部文件");
                            ui.selectable_value(&mut self.images, true, "图片");
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                hint(ui, "点击文件可多选")
                            });
                        });
                        let filter = self.query.to_lowercase();
                        let rows: Vec<_> = self
                            .entries
                            .iter()
                            .filter(|e| {
                                (!self.images || e.folder || is_photo(&e.name))
                                    && e.name.to_lowercase().contains(&filter)
                            })
                            .collect();
                        Frame::new()
                            .inner_margin(7)
                            .fill(BG)
                            .corner_radius(9.)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.set_height(h - 76.);
                                if self.incoming.is_some() {
                                    ui.spinner();
                                } else if self.error {
                                    hint(ui, "无法访问该位置，请重新选择或使用系统选择器。");
                                    if action(ui, "重试", false) {
                                        target = Some(self.folder.clone())
                                    }
                                } else if rows.is_empty() {
                                    hint(ui, "没有匹配的项目")
                                } else {
                                    ui.spacing_mut().item_spacing.y = 3.;
                                    ScrollArea::vertical()
                                        .id_salt((&self.folder, &filter, self.images))
                                        .auto_shrink([false, false])
                                        .show_rows(ui, 36., rows.len(), |ui, range| {
                                            for i in range {
                                                let e = rows[i];
                                                let chosen = self.selected.contains(&e.path);
                                                let (r, response) = ui.allocate_exact_size(
                                                    vec2(ui.available_width(), 36.),
                                                    Sense::click(),
                                                );
                                                response.widget_info(|| {
                                                    WidgetInfo::selected(
                                                        WidgetType::SelectableLabel,
                                                        true,
                                                        chosen,
                                                        &e.name,
                                                    )
                                                });
                                                if chosen
                                                    || response.hovered()
                                                    || response.has_focus()
                                                {
                                                    ui.painter().rect_filled(
                                                        r,
                                                        6.,
                                                        if chosen {
                                                            rgb(25, 58, 97)
                                                        } else {
                                                            RAISED
                                                        },
                                                    );
                                                }
                                                if response.has_focus() {
                                                    ui.painter().rect_stroke(
                                                        r,
                                                        6.,
                                                        Stroke::new(1., ICE),
                                                        StrokeKind::Inside,
                                                    );
                                                }
                                                let y = r.center().y;
                                                glyph(
                                                    ui.painter(),
                                                    pos2(r.left() + 17., y),
                                                    if e.folder {
                                                        Icon::Folder
                                                    } else if is_photo(&e.name) {
                                                        Icon::Photo
                                                    } else {
                                                        Icon::File
                                                    },
                                                    if e.folder { ICE } else { MUTED },
                                                );
                                                let name = Rect::from_min_max(
                                                    r.left_top() + vec2(36., 0.),
                                                    r.right_bottom() - vec2(117., 0.),
                                                );
                                                ui.painter()
                                                    .with_clip_rect(name.intersect(ui.clip_rect()))
                                                    .text(
                                                        name.left_center(),
                                                        Align2::LEFT_CENTER,
                                                        &e.name,
                                                        FontId::proportional(14.),
                                                        INK,
                                                    );
                                                if !e.folder {
                                                    ui.painter().text(
                                                        pos2(r.right() - 35., y),
                                                        Align2::RIGHT_CENTER,
                                                        size(e.len),
                                                        FontId::monospace(12.),
                                                        MUTED,
                                                    );
                                                }
                                                if chosen {
                                                    glyph(
                                                        ui.painter(),
                                                        pos2(r.right() - 16., y),
                                                        Icon::Check,
                                                        ICE,
                                                    );
                                                }
                                                if response.on_hover_text(&e.name).clicked() {
                                                    if e.folder {
                                                        target = Some(e.path.clone())
                                                    } else if chosen {
                                                        self.selected.retain(|p| p != &e.path)
                                                    } else {
                                                        self.selected.push(e.path.clone())
                                                    }
                                                }
                                            }
                                        });
                                }
                            });
                    });
                });
                ui.separator();
                ui.horizontal(|ui| {
                    hint(ui, format!("已选 {} 个文件", self.selected.len()));
                    if !self.selected.is_empty() && ui.link("清空").clicked() {
                        self.selected.clear()
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled_ui(!self.selected.is_empty(), |ui| {
                                button(ui, Icon::Plus, "加入待发送", true, 132.).clicked()
                            })
                            .inner
                        {
                            done = Some(std::mem::take(&mut self.selected))
                        }
                        if ui.button("取消").clicked() {
                            done = Some(vec![])
                        }
                    });
                });
            });
        if dialog.should_close() {
            return Some(vec![]);
        }
        if let Some(dir) = target {
            self.navigate(dir)
        }
        done
    }
}
pub fn is_photo(name: &str) -> bool {
    picture(name)
        || name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "gif" | "heic" | "webp" | "bmp" | "avif" | "tiff"
            )
        })
}
#[cfg(test)]
mod tests {
    #[test]
    fn directories_first_and_hidden_filtered() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("z")).unwrap();
        for name in ["a.jpg", ".secret"] {
            std::fs::write(dir.path().join(name), []).unwrap()
        }
        let rows = super::entries(dir.path()).unwrap();
        assert_eq!(
            rows.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["z", "a.jpg"]
        );
    }
}
