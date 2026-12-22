//! DiscMaster desktop app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod advanced;
mod app;
mod discmap;
mod os;
mod sunburst;

use eframe::egui;

fn main() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        // A worker panic is reported in the window; only a UI panic is fatal.
        if std::thread::current().name() == Some("main") {
            os::report_fatal(&info.to_string());
        }
    }));

    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/discmaster.png")).expect("bundled icon");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("discmaster")
            .with_icon(icon)
            .with_inner_size([760.0, 680.0])
            .with_min_inner_size([520.0, 440.0]),
        ..Default::default()
    };
    let run = eframe::run_native("DiscMaster", options, Box::new(|cc| Ok(Box::new(app::App::new(&cc.egui_ctx)))));
    if let Err(e) = run {
        os::report_fatal(&format!("Could not open the window: {e}"));
        std::process::exit(1);
    }
}
