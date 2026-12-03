mod app;
mod app_log;
mod bar_close_audio;
mod charts;
mod config;
mod market;
mod network;
mod symbol_catalog;
mod theme;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = config::UiConfig::load()?;
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([760.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "UI · OHLCV",
        options,
        Box::new(move |cc| Ok(Box::new(app::ChartApp::new(cc, config)))),
    )?;
    Ok(())
}
