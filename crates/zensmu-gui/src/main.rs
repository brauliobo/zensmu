mod app;
mod elevate;
mod views;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("zensmu-gui panic: {info}");
        default_hook(info);
    }));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("zensmu — AMD Ryzen SMU Control & Telemetry")
            .with_inner_size([1380.0, 860.0])
            .with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "zensmu",
        options,
        Box::new(|cc| Ok(Box::new(app::ZensmuApp::new(cc)))),
    )
}
