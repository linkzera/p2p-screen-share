use std::sync::Once;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use salinha_protocol::{parse_server_message, ClientMessage, ServerMessage};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::{debug, warn};

static TLS_CRYPTO_INIT: Once = Once::new();

/// Ensures `rustls` has a process-wide `CryptoProvider` (`ring`) installed before opening
/// `wss://` connections via `tokio-tungstenite`.
#[allow(deprecated)]
pub fn ensure_rustls_crypto_provider() {
    TLS_CRYPTO_INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[derive(Debug, Clone)]
pub struct SignalingClientConfig {
    pub url: String,
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
}

impl SignalingClientConfig {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            initial_backoff_ms: 500,
            max_backoff_ms: 15_000,
        }
    }
}

#[derive(Debug)]
pub enum SignalingCommand {
    Send(ClientMessage),
    Disconnect,
}

#[derive(Debug, Clone)]
pub enum SignalingEvent {
    Connected,
    Reconnecting { attempt: u32, delay_ms: u64 },
    Disconnected,
    Message(ServerMessage),
    Error(String),
}

#[derive(Clone)]
pub struct SignalingClientHandle {
    cmd_tx: mpsc::Sender<SignalingCommand>,
}

impl SignalingClientHandle {
    pub fn send(&self, msg: ClientMessage) -> Result<(), String> {
        self.cmd_tx
            .try_send(SignalingCommand::Send(msg))
            .map_err(|err| format!("Falha ao enfileirar sinalização: {err}"))
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.try_send(SignalingCommand::Disconnect);
    }
}

/// Computes exponential reconnect backoff with 0–30% additive jitter.
pub fn compute_reconnect_delay_ms(
    attempt: u32,
    initial_ms: u64,
    max_ms: u64,
    jitter_unit: f64,
) -> u64 {
    let shift = attempt.min(16);
    let base = initial_ms.saturating_mul(1_u64 << shift).min(max_ms);
    let clamped_jitter = jitter_unit.clamp(0.0, 1.0);
    let jitter_ms = ((base as f64) * 0.3 * clamped_jitter).round() as u64;
    base.saturating_add(jitter_ms)
        .min(max_ms.saturating_add(max_ms / 3))
}

pub struct SignalingClient;

impl SignalingClient {
    /// Spawns the WebSocket signaling client task with automatic reconnect/backoff.
    pub fn connect(
        config: SignalingClientConfig,
    ) -> (SignalingClientHandle, mpsc::Receiver<SignalingEvent>) {
        ensure_rustls_crypto_provider();
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<SignalingCommand>(256);
        let (evt_tx, evt_rx) = mpsc::channel::<SignalingEvent>(256);

        tokio::spawn(async move {
            let mut attempt: u32 = 0;

            'outer: loop {
                debug!("[rtc-signaling] connecting to {}", config.url);
                match connect_async(&config.url).await {
                    Ok((ws_stream, _)) => {
                        attempt = 0;
                        if evt_tx.send(SignalingEvent::Connected).await.is_err() {
                            break 'outer;
                        }

                        let (mut write, mut read) = ws_stream.split();

                        loop {
                            tokio::select! {
                                cmd = cmd_rx.recv() => {
                                    match cmd {
                                        Some(SignalingCommand::Send(msg)) => {
                                            match serde_json::to_string(&msg) {
                                                Ok(json) => {
                                                    if let Err(err) = write.send(WsMessage::Text(json.into())).await {
                                                        warn!("[rtc-signaling] send failed: {err}");
                                                        break;
                                                    }
                                                }
                                                Err(err) => {
                                                    let _ = evt_tx.send(SignalingEvent::Error(format!("Erro de serialização: {err}"))).await;
                                                }
                                            }
                                        }
                                        Some(SignalingCommand::Disconnect) | None => {
                                            let _ = write.close().await;
                                            let _ = evt_tx.send(SignalingEvent::Disconnected).await;
                                            break 'outer;
                                        }
                                    }
                                }
                                incoming = read.next() => {
                                    match incoming {
                                        Some(Ok(WsMessage::Text(text))) => {
                                            if let Some(msg) = parse_server_message(&text) {
                                                if evt_tx.send(SignalingEvent::Message(msg)).await.is_err() {
                                                    break 'outer;
                                                }
                                            }
                                        }
                                        Some(Ok(WsMessage::Binary(bin))) => {
                                            if let Ok(text) = std::str::from_utf8(&bin) {
                                                if let Some(msg) = parse_server_message(text) {
                                                    if evt_tx.send(SignalingEvent::Message(msg)).await.is_err() {
                                                        break 'outer;
                                                    }
                                                }
                                            }
                                        }
                                        Some(Ok(WsMessage::Ping(payload))) => {
                                            if write.send(WsMessage::Pong(payload)).await.is_err() {
                                                break;
                                            }
                                        }
                                        Some(Ok(WsMessage::Pong(_))) => {}
                                        Some(Ok(WsMessage::Close(_))) | None => {
                                            break;
                                        }
                                        Some(Err(err)) => {
                                            warn!("[rtc-signaling] socket error: {err}");
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        warn!("[rtc-signaling] connection error: {err}");
                        let _ = evt_tx
                            .send(SignalingEvent::Error(format!(
                                "Falha ao conectar na sinalização: {err}"
                            )))
                            .await;
                    }
                }

                let jitter: f64 = rand::rng().random();
                let delay_ms = compute_reconnect_delay_ms(
                    attempt,
                    config.initial_backoff_ms,
                    config.max_backoff_ms,
                    jitter,
                );
                attempt = attempt.saturating_add(1);

                if evt_tx
                    .send(SignalingEvent::Reconnecting { attempt, delay_ms })
                    .await
                    .is_err()
                {
                    break 'outer;
                }

                let sleep = tokio::time::sleep(Duration::from_millis(delay_ms));
                tokio::pin!(sleep);

                loop {
                    tokio::select! {
                        _ = &mut sleep => break,
                        cmd = cmd_rx.recv() => {
                            match cmd {
                                Some(SignalingCommand::Disconnect) | None => {
                                    let _ = evt_tx.send(SignalingEvent::Disconnected).await;
                                    break 'outer;
                                }
                                Some(SignalingCommand::Send(ClientMessage::LeaveRoom)) => {
                                    // Sessão encerrada enquanto offline: termina a
                                    // task na hora para o loop de reconexão não
                                    // reentrar na sala depois.
                                    let _ = evt_tx.send(SignalingEvent::Disconnected).await;
                                    break 'outer;
                                }
                                Some(SignalingCommand::Send(_)) => {
                                    // Drop outbound messages queued while disconnected; caller resyncs on Connected.
                                }
                            }
                        }
                    }
                }
            }
        });

        (SignalingClientHandle { cmd_tx }, evt_rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_backoff_doubles_and_caps_with_jitter() {
        assert_eq!(compute_reconnect_delay_ms(0, 500, 15_000, 0.0), 500);
        assert_eq!(compute_reconnect_delay_ms(1, 500, 15_000, 0.0), 1_000);
        assert_eq!(compute_reconnect_delay_ms(2, 500, 15_000, 0.0), 2_000);
        assert_eq!(compute_reconnect_delay_ms(10, 500, 15_000, 0.0), 15_000);
        assert_eq!(compute_reconnect_delay_ms(0, 500, 15_000, 1.0), 650);
    }

    #[test]
    fn rustls_client_config_builds_without_panicking_after_provider_init() {
        ensure_rustls_crypto_provider();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    }

    #[tokio::test]
    #[ignore = "requires outbound internet access to Render signaling server"]
    async fn connects_to_live_wss_signaling_endpoint() {
        let (handle, mut rx) = SignalingClient::connect(SignalingClientConfig::new(
            "wss://salinha-p2p-signaling.onrender.com",
        ));
        let ev = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("timed out connecting to wss://salinha-p2p-signaling.onrender.com");
        assert!(
            matches!(ev, Some(SignalingEvent::Connected)),
            "expected Connected, got {ev:?}"
        );
        handle.disconnect();
    }

    #[tokio::test]
    async fn leave_room_queued_while_disconnected_ends_the_client_task() {
        // Porta sem servidor: a conexão falha e a task entra no backoff.
        let (handle, mut rx) =
            SignalingClient::connect(SignalingClientConfig::new("ws://127.0.0.1:9"));
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting first event");
        assert!(
            matches!(ev, Some(SignalingEvent::Error(_))),
            "expected Error, got {ev:?}"
        );
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting reconnecting event");
        match ev {
            Some(SignalingEvent::Reconnecting { attempt, .. }) => assert_eq!(attempt, 1),
            other => panic!("expected Reconnecting, got {other:?}"),
        }

        // Leave-room enfileirado durante o backoff encerra a task na hora.
        handle
            .send(ClientMessage::LeaveRoom)
            .expect("enqueue leave-room");
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("timed out waiting disconnected event");
        assert!(
            matches!(ev, Some(SignalingEvent::Disconnected)),
            "expected Disconnected, got {ev:?}"
        );

        // A task terminou: o canal de eventos fecha em seguida.
        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("channel should close");
        assert!(ev.is_none(), "expected channel closed, got {ev:?}");
    }
}
