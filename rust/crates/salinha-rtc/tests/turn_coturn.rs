//! Validação manual contra um servidor TURN real (coturn) para SAL-25.
//!
//! Requer um coturn acessível com credenciais long-term. Exemplo:
//!
//! ```bash
//! SALINHA_TURN_TEST_USER=sal \
//! SALINHA_TURN_TEST_PASS=testpass \
//! SALINHA_TURN_TEST_URLS="turn:127.0.0.1:3478,turn:[::1]:3478" \
//! cargo test -p salinha-rtc --test turn_coturn -- --ignored --nocapture
//! ```
//!
//! Os dois URLs exercitam alocação/autenticação TURN e um round-trip de mídia
//! relayed (permission + channel bind + ChannelData/Data indication) em cada
//! família de endereço. O teste não roda no CI porque depende de um coturn
//! externo.

use std::env;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use salinha_rtc::stun::{parse_turn_servers_from_json, TurnServerConfig};
use salinha_rtc::turn::{TurnError, TurnSession};
use tokio::net::UdpSocket;

fn env_or(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn parse_urls(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn build_configs(urls: &[String], user: &str, pass: &str) -> Vec<TurnServerConfig> {
    let entries: Vec<serde_json::Value> = urls
        .iter()
        .map(|url| {
            serde_json::json!({
                "urls": url,
                "username": user,
                "credential": pass,
            })
        })
        .collect();
    let raw = serde_json::to_string(&entries).expect("serialize ICE config");
    parse_turn_servers_from_json(&raw)
}

async fn relay_roundtrip(session: &mut TurnSession, transport: &UdpSocket, relayed: SocketAddr) {
    let peer_socket = if relayed.is_ipv4() {
        UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await
            .expect("bind peer v4")
    } else {
        UdpSocket::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0))
            .await
            .expect("bind peer v6")
    };
    let peer_addr = peer_socket.local_addr().expect("peer addr");

    let mut buffered = Vec::new();
    session
        .send_to(transport, &peer_addr, b"ping-turn", &mut buffered)
        .await
        .expect("send_to via TURN relay");

    let mut peer_buf = [0u8; 2048];
    let (len, from) =
        tokio::time::timeout(Duration::from_secs(3), peer_socket.recv_from(&mut peer_buf))
            .await
            .expect("timeout waiting relayed datagram")
            .expect("recv peer");
    assert_eq!(&peer_buf[..len], b"ping-turn");
    assert_eq!(
        from, relayed,
        "o peer deve ver o pacote vindo do endereço relayed"
    );

    peer_socket
        .send_to(b"pong-turn", relayed)
        .await
        .expect("peer reply to relayed");

    let server = session.server_addr();
    let mut recv_buf = [0u8; 2048];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        // Mídia que chegou amortecida durante uma transação de controle.
        if drain_matching_media(session, &mut buffered, peer_addr, b"pong-turn") {
            break;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timeout waiting media via TURN");
        let (len, from) = tokio::time::timeout(remaining, transport.recv_from(&mut recv_buf))
            .await
            .expect("timeout recv media")
            .expect("recv media");
        if from != server {
            buffered.push((from, recv_buf[..len].to_vec()));
            continue;
        }
        if let Some(media) = session.handle_incoming(from, &recv_buf[..len]) {
            if media.peer == peer_addr && media.payload == b"pong-turn" {
                break;
            }
        }
    }
}

fn drain_matching_media(
    session: &TurnSession,
    buffered: &mut Vec<(SocketAddr, Vec<u8>)>,
    peer_addr: SocketAddr,
    expected: &[u8],
) -> bool {
    let server = session.server_addr();
    let mut found = false;
    let mut keep = Vec::new();
    for (from, bytes) in buffered.drain(..) {
        if !found && from == server {
            if let Some(media) = session.handle_incoming(from, &bytes) {
                if media.peer == peer_addr && media.payload == expected {
                    found = true;
                    continue;
                }
            }
        }
        keep.push((from, bytes));
    }
    *buffered = keep;
    found
}

#[tokio::test]
#[ignore = "requer servidor TURN/coturn real (ver docs/interoperability-matrix.md)"]
async fn turn_udp_allocation_and_relay_roundtrip_against_real_coturn() {
    let urls_raw = env_or("SALINHA_TURN_TEST_URLS", "turn:127.0.0.1:3478");
    let user = env_or("SALINHA_TURN_TEST_USER", "sal");
    let pass = env_or("SALINHA_TURN_TEST_PASS", "testpass");
    let urls = parse_urls(&urls_raw);
    let configs = build_configs(&urls, &user, &pass);
    assert_eq!(
        configs.len(),
        urls.len(),
        "todas as URLs de teste devem ser TURN com credenciais"
    );

    let socket_v4 = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0))
        .await
        .expect("bind socket v4");
    let socket_v6 = UdpSocket::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0))
        .await
        .ok();

    for config in configs {
        let label = config
            .urls
            .first()
            .cloned()
            .unwrap_or_else(|| "<sem url udp>".to_owned());
        let mut buffered = Vec::new();
        let mut session =
            TurnSession::establish(&socket_v4, socket_v6.as_ref(), &config, &mut buffered)
                .await
                .unwrap_or_else(|err| panic!("TURN establish falhou para {label}: {err}"));
        let relayed = session.relayed_addr();
        assert!(
            !relayed.ip().is_unspecified(),
            "relayed inválido para {label}: {relayed}"
        );
        let transport = if session.server_addr().is_ipv6() {
            socket_v6.as_ref().expect("socket v6 para servidor IPv6")
        } else {
            &socket_v4
        };
        relay_roundtrip(&mut session, transport, relayed).await;
        println!("TURN OK: {label} -> relayed {relayed}");
    }
}

#[tokio::test]
#[ignore = "requer servidor TURN/coturn real (ver docs/interoperability-matrix.md)"]
async fn turn_udp_rejects_wrong_credentials_against_real_coturn() {
    let urls_raw = env_or("SALINHA_TURN_TEST_URLS", "turn:127.0.0.1:3478");
    let user = env_or("SALINHA_TURN_TEST_USER", "sal");
    let urls = parse_urls(&urls_raw);
    let configs = build_configs(&urls, &user, "senha-errada-sintetica");
    let socket_v4 = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0))
        .await
        .expect("bind socket v4");
    let socket_v6 = UdpSocket::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0))
        .await
        .ok();

    for config in configs {
        let mut buffered = Vec::new();
        let result =
            TurnSession::establish(&socket_v4, socket_v6.as_ref(), &config, &mut buffered).await;
        assert!(
            matches!(result, Err(TurnError::AuthFailed)),
            "credenciais inválidas devem resultar em AuthFailed para {config:?}"
        );
    }
}
