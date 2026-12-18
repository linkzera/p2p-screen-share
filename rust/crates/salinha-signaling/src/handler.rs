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

use crate::ice_servers::shared_ice_servers_provider;
use crate::state::SignalingState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    status: &'static str,
    rooms: usize,
    peers: usize,
    protocol_version: u32,
}

pub async fn ice_servers_handler(
    State(state): State<Arc<Mutex<SignalingState>>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let ip = {
        let guard = state.lock().await;
        extract_client_ip(&headers, addr, guard.config.trust_proxy)
    };
    let allowed = {
        let mut guard = state.lock().await;
        guard.record_ice_servers_fetch(&ip)
    };
    if !allowed {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            ],
            "Too Many Requests",
        )
            .into_response();
    }

    match shared_ice_servers_provider().get_ice_servers().await {
        Ok(servers) => (
            StatusCode::OK,
            [
                // Viewer web (outra origem, Cloudflare Pages) busca credenciais
                // TURN curtas daqui; o endpoint é público por design.
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                (header::CACHE_CONTROL, "private, no-store"),
                (header::CONTENT_TYPE, "application/json"),
            ],
            Json(servers),
        )
            .into_response(),
        Err(()) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                (header::CACHE_CONTROL, "private, no-store"),
            ],
            "ICE servers unavailable",
        )
            .into_response(),
    }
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

/// Decide o que fazer no tick de heartbeat do servidor, tolerando rajadas em
/// que o Ping nem chega a ser enfileirado na fila de saída do peer.
///
/// - Ping enfileirado e sem mensagem do cliente até o próximo tick: conexão
///   morta, encerra (comportamento original).
/// - Ping não enfileirado (fila cheia): tolera até 2 ticks consecutivos,
///   encerrando só quando o cliente de fato parece congelado.
#[derive(Default)]
struct HeartbeatTracker {
    pending_ping: bool,
    missed_pings: u32,
}

impl HeartbeatTracker {
    /// Retorna `false` quando a conexão deve ser encerrada.
    fn on_tick(&mut self, received_since_tick: bool, enqueue_ok: bool) -> bool {
        if received_since_tick {
            // Cliente vivo (qualquer mensagem conta, como Pong); limpa pendências.
            self.pending_ping = false;
            self.missed_pings = 0;
        } else if self.pending_ping {
            // Ping anterior foi enfileirado e não houve resposta: conexão morta.
            return false;
        }
        if enqueue_ok {
            self.pending_ping = true;
            self.missed_pings = 0;
        } else {
            self.pending_ping = false;
            self.missed_pings += 1;
            return self.missed_pings < 2;
        }
        true
    }
}

impl PeerGuard {
    async fn cleanup(self) {
        let mut guard = self.state.lock().await;
        guard.unregister_peer(&self.peer_id);
    }
}

async fn handle_socket(socket: WebSocket, state: Arc<Mutex<SignalingState>>, ip: String) {
    let (tx, mut rx) = mpsc::channel::<Message>(256);

    let heartbeat_tx = tx.clone();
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
    // Fila de saída cheia em um tick é transitório (rajada de relay); só
    // encerra a conexão se não conseguir nem enfileirar o Ping em 2 ticks
    // consecutivos (cliente de fato congelado).
    let mut heartbeat_state = HeartbeatTracker::default();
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
                let received_since_tick = is_alive;
                is_alive = false;
                let enqueue_ok = heartbeat_tx.try_send(Message::Ping(Bytes::new())).is_ok();
                if !heartbeat_state.on_tick(received_since_tick, enqueue_ok) {
                    warn!("[signaling] heartbeat perdido; encerrando conexão do peer {peer_id}");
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
                                let raw = std::str::from_utf8(&bin).unwrap_or("");
                                let should_disconnect = {
                                    let mut guard = state.lock().await;
                                    guard.handle_raw_message(&peer_id, raw)
                                };
                                if should_disconnect {
                                    break;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_survives_enqueue_burst_without_pending_ping() {
        let mut tracker = HeartbeatTracker::default();
        // Tick 1: fila cheia logo de cara (rajada), sem ping pendente — tolera.
        assert!(tracker.on_tick(false, false));
        // Tick 2: fila liberada e ping entra.
        assert!(tracker.on_tick(false, true));
    }

    #[test]
    fn heartbeat_breaks_after_two_consecutive_enqueue_failures() {
        let mut tracker = HeartbeatTracker::default();
        // Sem mensagens do cliente e fila cheia duas vezes seguidas.
        assert!(tracker.on_tick(false, false));
        assert!(!tracker.on_tick(false, false));
    }

    #[test]
    fn heartbeat_breaks_when_enqueued_ping_goes_unanswered() {
        let mut tracker = HeartbeatTracker::default();
        assert!(tracker.on_tick(true, true));
        // Ping enfileirado e nenhuma mensagem até o próximo tick: morte.
        assert!(!tracker.on_tick(false, true));
    }

    #[test]
    fn heartbeat_continues_while_client_sends_messages() {
        let mut tracker = HeartbeatTracker::default();
        assert!(tracker.on_tick(false, false));
        // Mensagens chegando = cliente vivo: zera pendências mesmo com ping travado.
        assert!(tracker.on_tick(true, false));
        assert!(tracker.on_tick(true, false));
    }
}
