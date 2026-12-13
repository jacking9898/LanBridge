#![recursion_limit = "256"]
#![cfg_attr(windows, windows_subsystem = "windows")]
mod attachments;
mod client;
mod http;
mod identity;
mod lan;
mod names;
mod picker;
mod room;
mod server;
mod storage;
mod theme;
mod ui;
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
        let ico = include_bytes!("../src/LanBridge.ico");
        let entry = 6 + 16 * (u16::from_le_bytes([ico[4], ico[5]]) as usize - 1);
        let start = u32::from_le_bytes(ico[entry + 12..entry + 16].try_into()?) as usize;
        let icon = eframe::icon_data::from_png_bytes(&ico[start..])?;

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
    Ok(())
}
