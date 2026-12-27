#![recursion_limit = "256"]
#![cfg_attr(windows, windows_subsystem = "windows")]
mod attachments;
mod client;
mod http;
mod identity;
mod known;
mod lan;
mod names;
mod pairing;
mod picker;
mod room;
mod seal;
mod server;
mod storage;
mod theme;
mod trust;
mod ui;
mod update;
mod update_install;
mod vault;
fn main() -> anyhow::Result<()> {
    let test = std::env::args().any(|s| s == "--loopback");
    let runtime = tokio::runtime::Runtime::new()?;
    let (server, origin) = runtime.block_on(server::Server::start(test))?;
    let url = format!("{origin}/#{}", server.admin);
    if std::env::args().any(|s| s == "--no-browser") {
        println!("{url}");
        runtime.block_on(server.exit.cancelled());
    } else {
        // On macOS, leave the bundle's Retina ICNS in control of the Dock.
        // An omitted icon would make eframe install its own default instead.
        #[cfg(target_os = "macos")]
        let icon = eframe::egui::IconData::default();
        #[cfg(windows)]
        let icon = windows_icon()?;

        let options = eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_icon(icon)
                .with_inner_size([1056., 736.])
                .with_min_inner_size([840., 620.])
                .with_active(!test),
            ..Default::default()
        };
        let service = server.clone();
        eframe::run_native(
            "近传 · LanBridge",
            options,
            Box::new(move |cc| Ok(Box::new(ui::App::new(&cc.egui_ctx, service, origin)))),
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    server.shutdown();
    drop(runtime);
    update_install::finish_restart()
}

#[cfg(any(windows, test))]
fn windows_icon() -> image::ImageResult<eframe::egui::IconData> {
    // The ICO decoder selects the best frame regardless of directory order.
    let image = image::load_from_memory_with_format(
        include_bytes!("../src/LanBridge.ico"),
        image::ImageFormat::Ico,
    )?
    .into_rgba8();
    let (width, height) = image.dimensions();
    Ok(eframe::egui::IconData {
        width,
        height,
        rgba: image.into_raw(),
    })
}

#[test]
fn window_icon_has_high_resolution_and_transparency() {
    let icon = windows_icon().unwrap();
    assert_eq!((icon.width, icon.height), (256, 256));
    assert_eq!(icon.rgba[3], 0);
    assert!(icon.rgba.chunks_exact(4).any(|pixel| pixel[3] == 255));
}
