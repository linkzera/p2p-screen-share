#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod diagnostics;
mod peer_audio;
mod session;
mod theme;
mod update;
mod video_pixels;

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

    // Panics em qualquer thread caem apenas no stderr invisível da GUI
    // Windows; registra thread/local/mensagem em salinha.log antes do hook
    // padrão, para que crashs tenham trilha no diagnóstico.
    let default_panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic sem mensagem".to_owned());
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<sem nome>");
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "local desconhecido".to_owned());
        tracing::error!("panic na thread '{thread_name}' em {location}: {msg}");
        default_panic_hook(info);
    }));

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
