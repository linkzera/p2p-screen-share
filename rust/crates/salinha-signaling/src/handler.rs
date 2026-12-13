use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{SinkExt, StreamExt};
use salinha_protocol::PROTOCOL_VERSION;
use serde::Serialize;
use tokio::sync::{mpsc, Mutex};
use tracing::warn;

use crate::state::SignalingState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    status: &'static str,
    rooms: usize,
    peers: usize,
    protocol_version: u32,
}

pub async fn health_handler(
    State(state): State<Arc<Mutex<SignalingState>>>,
) -> Json<HealthResponse> {
    let guard = state.lock().await;
    Json(HealthResponse {
        status: "ok",
        rooms: guard.rooms.len(),
        peers: guard.peers.len(),
        protocol_version: PROTOCOL_VERSION,
    })
}

pub async fn root_or_ws_handler(
    State(state): State<Arc<Mutex<SignalingState>>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    match ws {
        Ok(upgrade) => handle_ws_upgrade(state, addr, headers, upgrade).await,
        Err(_) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Salinha P2P signaling server. Use uma conexão WebSocket.",
        )
            .into_response(),
    }
}

pub async fn ws_fallback_handler(
    State(state): State<Arc<Mutex<SignalingState>>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    match ws {
        Ok(upgrade) => handle_ws_upgrade(state, addr, headers, upgrade).await,
        Err(_) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Not found",
        )
            .into_response(),
    }
}

async fn handle_ws_upgrade(
    state: Arc<Mutex<SignalingState>>,
    addr: SocketAddr,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let (ip, max_payload_bytes, can_accept) = {
        let guard = state.lock().await;
        let ip = extract_client_ip(&headers, addr, guard.config.trust_proxy);
        let can_accept = guard.can_accept_connection(&ip);
        (ip, guard.config.max_payload_bytes, can_accept)
    };

    if !can_accept {
        return (StatusCode::TOO_MANY_REQUESTS, "Too Many Connections").into_response();
    }

    ws.max_message_size(max_payload_bytes)
        .max_frame_size(max_payload_bytes)
        .on_upgrade(move |socket| handle_socket(socket, state, ip))
}

fn extract_client_ip(headers: &HeaderMap, addr: SocketAddr, trust_proxy: bool) -> String {
    if trust_proxy {
        if let Some(forwarded) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(first) = forwarded.split(',').next().map(str::trim) {
                if !first.is_empty() && first.len() <= 64 {
                    return first.to_owned();
                }
            }
        }
    }
    addr.ip().to_string()
}

struct PeerGuard {
    state: Arc<Mutex<SignalingState>>,
    peer_id: String,
}

impl PeerGuard {
    async fn cleanup(self) {
        let mut guard = self.state.lock().await;
        guard.unregister_peer(&self.peer_id);
    }
}

async fn handle_socket(socket: WebSocket, state: Arc<Mutex<SignalingState>>, ip: String) {
    let (tx, mut rx) = mpsc::channel::<Message>(256);

    let (peer_id, heartbeat_interval_ms) = {
        let mut guard = state.lock().await;
        if !guard.can_accept_connection(&ip) {
            return;
        }
        let peer_id = guard.register_peer(ip, tx);
        (peer_id, guard.config.heartbeat_interval_ms)
    };

    let guard = PeerGuard {
        state: Arc::clone(&state),
        peer_id: peer_id.clone(),
    };

    let (mut ws_sender, mut ws_receiver) = socket.split();

    let send_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if ws_sender.send(msg).await.is_err() {
                break;
            }
        }
        let _ = ws_sender.close().await;
    });
    let send_abort = send_task.abort_handle();

    let mut is_alive = true;
    let mut heartbeat = if heartbeat_interval_ms > 0 {
        let mut interval = tokio::time::interval(Duration::from_millis(heartbeat_interval_ms));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Some(interval)
    } else {
        None
    };

    if let Some(ref mut interval) = heartbeat {
        // Consume the immediate initial tick.
        interval.tick().await;
    }

    loop {
        tokio::select! {
            _ = async {
                if let Some(ref mut interval) = heartbeat {
                    interval.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                if !is_alive {
                    break;
                }
                is_alive = false;
                let tx_opt = {
                    let guard = state.lock().await;
                    guard.peers.get(&peer_id).map(|p| p.tx.clone())
                };
                if let Some(tx) = tx_opt {
                    if tx.try_send(Message::Ping(Bytes::new())).is_err() {
                        break;
                    }
                } else {
                    break;
                }
            }
            incoming = ws_receiver.next() => {
                match incoming {
                    Some(Ok(msg)) => {
                        match msg {
                            Message::Text(text) => {
                                is_alive = true;
                                let should_disconnect = {
                                    let mut guard = state.lock().await;
                                    guard.handle_raw_message(&peer_id, &text)
                                };
                                if should_disconnect {
                                    break;
                                }
                            }
                            Message::Binary(bin) => {
                                is_alive = true;
                                match std::str::from_utf8(&bin) {
                                    Ok(text) => {
                                        let should_disconnect = {
                                            let mut guard = state.lock().await;
                                            guard.handle_raw_message(&peer_id, text)
                                        };
                                        if should_disconnect {
                                            break;
                                        }
                                    }
                                    Err(_) => {
                                        let mut guard = state.lock().await;
                                        guard.handle_raw_message(&peer_id, "");
                                    }
                                }
                            }
                            Message::Pong(_) => {
                                is_alive = true;
                            }
                            Message::Ping(_) => {
                                is_alive = true;
                            }
                            Message::Close(_) => {
                                break;
                            }
                        }
                    }
                    Some(Err(err)) => {
                        warn!("[signaling] socket error: {}", err);
                        break;
                    }
                    None => break,
                }
            }
        }
    }

    guard.cleanup().await;
    if tokio::time::timeout(Duration::from_millis(500), send_task)
        .await
        .is_err()
    {
        send_abort.abort();
    }
}
