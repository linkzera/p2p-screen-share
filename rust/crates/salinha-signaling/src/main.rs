use std::net::{IpAddr, SocketAddr};

use salinha_signaling::{start_server, SignalingConfig};
use tracing::{error, info};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8787);
    let host: IpAddr = std::env::var("HOST")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| "0.0.0.0".parse().expect("valid default IP"));
    let trust_proxy = std::env::var("TRUST_PROXY").is_ok_and(|v| v == "1");

    let config = SignalingConfig {
        trust_proxy,
        ..Default::default()
    };

    let bind_addr = SocketAddr::new(host, port);
    let server = match start_server(bind_addr, config).await {
        Ok(srv) => srv,
        Err(err) => {
            error!("[signaling] failed to start: {err}");
            std::process::exit(1);
        }
    };

    info!("[signaling] listening on ws://{}", server.addr);

    wait_for_shutdown_signal().await;
    info!("[signaling] received shutdown signal, shutting down...");

    if let Err(err) = server.close().await {
        error!("[signaling] error during shutdown: {err}");
        std::process::exit(1);
    }
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
