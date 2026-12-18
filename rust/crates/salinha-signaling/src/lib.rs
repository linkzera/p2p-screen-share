pub mod handler;
pub mod ice_servers;
pub mod state;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::connect_info::ConnectInfo;
use axum::routing::get;
use axum::Router;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;

use crate::handler::{health_handler, root_or_ws_handler, ws_fallback_handler};
use crate::state::SignalingState;

pub const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 10_000;
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 256 * 1024;
pub const DEFAULT_MAX_ROOMS: usize = 1_000;
pub const DEFAULT_MAX_PEERS: usize = 2_000;
pub const DEFAULT_MAX_CONNECTIONS_PER_IP: usize = 32;
pub const DEFAULT_RATE_CAPACITY: f64 = 240.0;
pub const DEFAULT_RATE_REFILL_PER_SECOND: f64 = 120.0;
pub const DEFAULT_MAX_RATE_VIOLATIONS: u32 = 10;
pub const DEFAULT_JOIN_ATTEMPTS_PER_MINUTE: usize = 60;
/// TTL do "tombstone" de sala encerrada (paridade com
/// `DEFAULT_ENDED_ROOM_TTL_MS` do servidor TS): o código fica bloqueado por
/// este período após o último `leave-room` explícito.
pub const DEFAULT_ENDED_ROOM_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct RateLimitConfig {
    pub capacity: f64,
    pub refill_per_second: f64,
    pub max_violations: u32,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_RATE_CAPACITY,
            refill_per_second: DEFAULT_RATE_REFILL_PER_SECOND,
            max_violations: DEFAULT_MAX_RATE_VIOLATIONS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SignalingConfig {
    pub heartbeat_interval_ms: u64,
    pub max_payload_bytes: usize,
    pub max_rooms: usize,
    pub max_peers: usize,
    pub max_connections_per_ip: usize,
    pub join_attempts_per_minute: usize,
    pub rate_limit: RateLimitConfig,
    /// How long a room code stays blocked after its last member leaves via
    /// explicit `leave-room`.
    pub ended_room_ttl: Duration,
    /// Trust `X-Forwarded-For` header (only enable behind a trusted reverse proxy).
    pub trust_proxy: bool,
}

impl Default for SignalingConfig {
    fn default() -> Self {
        Self {
            heartbeat_interval_ms: DEFAULT_HEARTBEAT_INTERVAL_MS,
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
            max_rooms: DEFAULT_MAX_ROOMS,
            max_peers: DEFAULT_MAX_PEERS,
            max_connections_per_ip: DEFAULT_MAX_CONNECTIONS_PER_IP,
            join_attempts_per_minute: DEFAULT_JOIN_ATTEMPTS_PER_MINUTE,
            rate_limit: RateLimitConfig::default(),
            ended_room_ttl: DEFAULT_ENDED_ROOM_TTL,
            trust_proxy: false,
        }
    }
}

pub struct SignalingServer {
    pub addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<std::io::Result<()>>,
}

impl SignalingServer {
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub async fn close(mut self) -> std::io::Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        match self.task.await {
            Ok(res) => res,
            Err(err) => Err(std::io::Error::other(err)),
        }
    }
}

pub fn build_router(state: Arc<Mutex<SignalingState>>) -> Router {
    Router::new()
        .route("/", get(root_or_ws_handler))
        .route("/healthz", get(health_handler))
        .route("/health", get(health_handler))
        .route("/api/ice-servers", get(handler::ice_servers_handler))
        .fallback(ws_fallback_handler)
        .with_state(state)
}

/// Starts the WebSocket signaling server on `bind_addr`.
pub async fn start_server(
    bind_addr: SocketAddr,
    config: SignalingConfig,
) -> std::io::Result<SignalingServer> {
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let state = Arc::new(Mutex::new(SignalingState::new(config)));
    let app = build_router(state);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let _ = ConnectInfo::<SocketAddr>;

    Ok(SignalingServer {
        addr: local_addr,
        shutdown_tx: Some(shutdown_tx),
        task,
    })
}
