#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod diagnostics;
mod peer_audio;
mod session;
mod theme;
mod update;

use app::SalinhaApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(diagnostics::FileLogMakeWriter)
        .init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Salinha P2P")
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([820.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Salinha P2P",
        options,
        Box::new(|cc| Ok(Box::new(SalinhaApp::new(cc)))),
    )
}
