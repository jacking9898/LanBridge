use super::{Server, Workspace, size};
use crate::{
    theme::*,
    update::{self, Error, Package, VERSION},
    update_install,
};
use eframe::egui::*;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};
use zeroize::Zeroizing;

#[derive(Default)]
pub(super) struct Updates {
    pub(super) open: bool,
    state: State,
}

enum Event {
    Progress(u64, u64),
    Done(Result<Option<Package>, Error>),
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Checking(Receiver<Event>, Option<(u64, u64)>, bool),
    Access(Zeroizing<String>, bool),
    Current,
    Failed(&'static str),
    Ready(Arc<Package>, &'static str),
    Installing {
        result: Receiver<Result<(), update_install::Error>>,
        package: Arc<Package>,
        _guard: tokio::sync::OwnedMutexGuard<()>,
    },
}

fn start(token: Zeroizing<String>) -> State {
    let (tx, rx) = mpsc::channel();
    let authorized = !token.is_empty();
    std::thread::spawn(move || {
        let result = update::check(token, |n, total| tx.send(Event::Progress(n, total)).is_ok());
        let _ = tx.send(Event::Done(result));
    });
    State::Checking(rx, None, authorized)
}

fn blocker(views: &[Workspace]) -> Option<&'static str> {
    let view = &views[0];
    if views.len() > 1 || view.server.room.lock().unwrap().session.is_some() {
        Some("请先保存共享内容，断开其他电脑并结束本机共享。")
    } else if view.busy
        || view.transfer.is_some()
        || view.draft.loading.is_some()
        || view.draft.sending.is_some()
    {
        Some("请等待当前任务完成后再安装。")
    } else if !view.draft.queue.is_empty() || !view.message.is_empty() {
        Some("请先发送或清空待发送的文件和文字。")
    } else {
        None
    }
}

fn install(package: Arc<Package>, views: &[Workspace]) -> State {
    let Some(guard) = views[0].server.reserve_update() else {
        return State::Ready(package, "正在准备共享，请结束共享后再试。");
    };
    let (tx, result) = mpsc::channel();
    let files = package.clone();
    std::thread::spawn(move || {
        let _ = tx.send(update_install::install(
            &files.path,
            &files.version,
            &files.digest,
        ));
    });
    State::Installing {
        package,
        result,
        _guard: guard,
    }
}

impl Updates {
    pub(super) fn installing(&self) -> bool {
        matches!(self.state, State::Installing { .. })
    }
    pub(super) fn menu(&mut self, ui: &mut Ui) {
        let (heading, action) = match self.state {
            State::Checking(..) => ("正在更新 ▾", "查看下载进度"),
            State::Ready(..) => ("更新就绪 ▾", "安装更新"),
            State::Access(..) => ("菜单 ▾", "授权访问 GitHub"),
            State::Installing { .. } => ("安装中…", "正在安装"),
            _ => ("菜单 ▾", "检查更新"),
        };
        ui.menu_button(heading, |ui| {
            ui.set_min_width(174.);
            hint(ui, format!("近传  v{VERSION}"));
            ui.separator();
            if ui.button(action).clicked() {
                if matches!(self.state, State::Idle | State::Current | State::Failed(_)) {
                    self.state = start(Default::default());
                }
                ui.memory_mut(|m| m.stop_text_input());
                self.open = true;
                ui.close();
            }
            if ui.button("GitHub 版本页").clicked() {
                ui.ctx().open_url(OpenUrl::new_tab(update::PAGE));
                ui.close();
            }
        });
    }

    pub(super) fn poll(&mut self, ctx: &Context, server: &Server) {
        self.state = match &mut self.state {
            State::Checking(rx, progress, authorized) => loop {
                match rx.try_recv() {
                    Ok(Event::Progress(n, total)) => *progress = Some((n, total)),
                    Ok(Event::Done(Ok(Some(package)))) => {
                        break State::Ready(Arc::new(package), "");
                    }
                    Ok(Event::Done(Ok(None))) => break State::Current,
                    Ok(Event::Done(Err(Error::Access))) => {
                        ctx.memory_mut(|m| m.request_focus(Id::new("update-access")));
                        break State::Access(Default::default(), *authorized);
                    }
                    Ok(Event::Done(Err(Error::Message(msg)))) => break State::Failed(msg),
                    Err(TryRecvError::Disconnected) => break State::Failed("检查中断，请重试。"),
                    Err(TryRecvError::Empty) => return,
                }
            },
            State::Installing {
                result, package, ..
            } => match result.try_recv() {
                Ok(Ok(())) => {
                    server.shutdown();
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    State::Idle
                }
                Err(TryRecvError::Empty) => return,
                Ok(Err(update_install::Error::Manual(msg))) => State::Ready(package.clone(), msg),
                Ok(Err(update_install::Error::Invalid(msg))) => State::Failed(msg),
                Err(TryRecvError::Disconnected) => State::Failed("安装中断，请检查安装目录。"),
            },
            _ => return,
        };
    }

    pub(super) fn dialog(&mut self, ctx: &Context, views: &[Workspace]) {
        if !self.open {
            return;
        }
        let mut next = None;
        let mut close = false;
        let modal = Modal::new(Id::new("desktop-update")).frame(panel()).show(ctx, |ui| {
            ui.set_width(420.);
            title(ui, "近传更新");
            hint(ui, format!("当前版本  v{VERSION}   ·   GitHub Releases"));
            ui.separator();
            match &mut self.state {
                State::Idle => {},
                State::Checking(_, progress, _) => {
                    if let Some((n,total)) = *progress {
                        ui.label("发现新版，正在下载…");
                        ui.add(ProgressBar::new(n as f32 / total as f32).text(format!("{} / {}", size(n), size(total))));
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("正在检查新版本…");
                        });
                    }
                    if ui.button("取消").clicked() { close = true; }
                }
                State::Access(token, retry) => {
                    if *retry {
                        ui.colored_label(RED,"授权失败，请检查令牌是否过期或缺少仓库读取权限。");
                    } else {
                        ui.label("无法匿名访问版本，请使用有权查看此仓库的 GitHub 账号授权。");
                    }
                    hint(ui, "仅选择 jacking9898/LanBridge，授予 Contents 只读权限。令牌仅用于本次检查和下载，不保存到磁盘。");
                    ui.hyperlink_to("在 GitHub 创建细粒度令牌", "https://github.com/settings/personal-access-tokens/new");
                    let label = ui.label("本次访问令牌");
                    let mut field = TextEdit::singleline(&mut **token)
                        .id(Id::new("update-access"))
                        .password(true)
                        .hint_text("github_pat_…")
                        .char_limit(256)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    field.state.clear_undoer();
                    let response = field.response.labelled_by(label.id);
                    if token.is_empty() && ui.memory(|m| m.focused().is_none()) {
                        response.request_focus();
                    }
                    let submit = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let valid = token.trim().strip_prefix("github_pat_").is_some_and(|s| {
                        !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    });
                    ui.horizontal(|ui| {
                        if ui.add_enabled(valid, Button::new("授权并检查")).clicked() || valid && submit {
                            next = Some(start(std::mem::take(token)));
                        }
                        close = ui.button("取消").clicked();
                    });
                }
                State::Current => {
                    ui.colored_label(MINT, "已是最新版本。");
                    close = ui.button("完成").clicked();
                }
                State::Failed(msg) => {
                    ui.colored_label(RED, *msg);
                    ui.horizontal(|ui| {
                        if ui.button("重试").clicked() { next = Some(start(Default::default())); }
                        close = ui.button("关闭").clicked();
                    });
                }
                State::Ready(package, note) => {
                    ui.colored_label(MINT, format!("v{} 已下载，SHA-256 校验通过。", package.version));
                    hint(ui,"安装会保留旧版备份，然后重新启动近传。");
                    let blocked = blocker(views);
                    if let Some(msg) = blocked { ui.label(msg); }
                    if !note.is_empty() { ui.label(*note); }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(blocked.is_none(), Button::new("安装并重启")).clicked() {
                            next = Some(install(package.clone(), views));
                        }
                        if ui.button("另存 ZIP").clicked()
                            && let Some(folder) = rfd::FileDialog::new().pick_folder()
                        {
                            *note = if package.save(&folder).is_ok() { "已保存到所选文件夹。" } else { "保存失败，请确认目录可写、没有同名文件，或重新下载。" };
                        }
                        close = ui.button("稍后").clicked();
                    });
                }
                State::Installing { .. } => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("正在安装，完成后将自动重启…");
                    });
                }
            }
        });
        if let Some(next) = next {
            self.state = next;
        } else if !self.installing() && (close || modal.should_close()) {
            self.open = false;
            if !matches!(self.state, State::Ready(..)) {
                self.state = State::Idle;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::App;
    use eframe::egui;
    use std::time::Duration;

    fn frame(ctx: &Context, app: &mut App, events: Vec<egui::Event>) -> FullOutput {
        ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(840., 620.))),
                ..Default::default()
            },
            |ctx| app.show(ctx),
        )
    }

    fn locate(output: &FullOutput, label: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|s| {
            if let Shape::Text(t) = &s.shape
                && t.galley.text().contains(label)
            {
                let center = t.pos + t.galley.rect.center().to_vec2();
                return s.clip_rect.contains(center).then_some(center);
            }
            None
        })
    }

    #[test]
    fn menu_is_visible_and_authorization_never_pastes_into_a_draft() -> anyhow::Result<()> {
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (server, origin) = rt.block_on(Server::start(true))?;
        let ctx = Context::default();
        let mut app = App::new(&ctx, server.clone(), origin);
        let output = frame(&ctx, &mut app, vec![]);
        assert!(matches!(app.updates.state, State::Idle));
        let pos = locate(&output, "菜单").expect("desktop menu");
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        let output = frame(&ctx, &mut app, vec![]);
        assert!(locate(&output, "检查更新").is_some());
        assert!(locate(&output, "GitHub 版本页").is_some());
        Popup::close_all(&ctx);
        app.views[0].draft.text = true;
        app.views[0].message = "未发送".into();
        assert!(blocker(&app.views).is_some());
        let (tx, rx) = mpsc::channel();
        app.updates.state = State::Checking(rx, None, false);
        app.updates.open = true;
        assert!(tx.send(Event::Done(Err(Error::Access))).is_ok());
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        assert!(ctx.memory(|m| m.has_focus(Id::new("update-access"))));
        let output = frame(
            &ctx,
            &mut app,
            vec![egui::Event::Paste("sample_for_input_isolation".into())],
        );
        assert!(locate(&output, "授权并检查").is_some());
        assert!(locate(&output, "sample_for_input_isolation").is_none());
        assert!(
            matches!(&app.updates.state, State::Access(s, false) if **s == "sample_for_input_isolation")
        );
        let key = |key, pressed, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        frame(
            &ctx,
            &mut app,
            vec![key(Key::Escape, true, Modifiers::NONE)],
        );
        assert!(!app.updates.open);
        assert!(matches!(app.updates.state, State::Idle));
        frame(&ctx, &mut app, vec![key(Key::V, false, Modifiers::COMMAND)]);
        assert!(app.views[0].draft.loading.is_none());
        assert_eq!(app.views[0].message, "未发送");
        app.views[0].message.clear();
        assert!(blocker(&app.views).is_none());
        server.shutdown();
        Ok(())
    }

    #[test]
    fn installation_and_web_sharing_are_mutually_exclusive() -> anyhow::Result<()> {
        let _serial = crate::server::LOOPBACK_TEST.lock().unwrap();
        let rt = tokio::runtime::Runtime::new()?;
        let (server, _) = rt.block_on(Server::start(true))?;
        let guard = server.reserve_update().expect("idle room");
        rt.block_on(async {
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(40),
                    server.configure("on", "127.0.0.1")
                )
                .await
                .is_err()
            );
        });
        assert!(server.room.lock().unwrap().session.is_none());
        drop(guard);
        rt.block_on(server.configure("on", "127.0.0.1"))?;
        assert!(server.reserve_update().is_none());
        rt.block_on(server.configure("off", ""))?;
        assert!(server.reserve_update().is_some());
        server.shutdown();
        Ok(())
    }
}
