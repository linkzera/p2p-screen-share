use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use salinha_protocol::{
    parse_server_message, ClientMessage, IceCandidatePayload, SdpType, ServerMessage,
    SessionDescriptionPayload, MAX_PARTICIPANTS, PROTOCOL_VERSION,
};
use salinha_signaling::{start_server, RateLimitConfig, SignalingConfig, SignalingServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn spawn_test_server(config: SignalingConfig) -> SignalingServer {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    start_server(addr, config)
        .await
        .expect("start signaling server")
}

async fn connect_ws(port: u16) -> WsClient {
    let url = format!("ws://127.0.0.1:{port}");
    let (ws, _) = connect_async(url).await.expect("connect ws");
    ws
}

async fn connect_ws_with_forwarded_for(
    port: u16,
    forwarded_for: &str,
) -> Result<WsClient, tokio_tungstenite::tungstenite::Error> {
    let url = format!("ws://127.0.0.1:{port}");
    let mut request = url.into_client_request()?;
    request.headers_mut().insert(
        "x-forwarded-for",
        forwarded_for.parse().expect("valid header value"),
    );
    connect_async(request).await.map(|(ws, _)| ws)
}

async fn send_client(ws: &mut WsClient, msg: &ClientMessage) {
    let json = serde_json::to_string(msg).expect("serialize client msg");
    ws.send(WsMessage::Text(json.into()))
        .await
        .expect("send ws text");
}

async fn recv_server(ws: &mut WsClient) -> ServerMessage {
    let deadline = Duration::from_secs(3);
    tokio::time::timeout(deadline, async {
        loop {
            match ws.next().await {
                Some(Ok(WsMessage::Text(text))) => {
                    return parse_server_message(&text)
                        .unwrap_or_else(|| panic!("invalid server json: {text}"));
                }
                Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
                other => panic!("unexpected ws frame: {other:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for server message")
}

async fn fetch_healthz_counts(port: u16) -> (usize, usize) {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect tcp");
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write healthz");
    let mut buf = String::new();
    stream.read_to_string(&mut buf).await.expect("read healthz");
    let body = buf.split("\r\n\r\n").nth(1).expect("body");
    let json: serde_json::Value = serde_json::from_str(body).expect("json");
    let rooms = json["rooms"].as_u64().expect("rooms") as usize;
    let peers = json["peers"].as_u64().expect("peers") as usize;
    (rooms, peers)
}

async fn wait_for_healthz_at_most(
    port: u16,
    max_rooms: usize,
    max_peers: usize,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    for attempt in 0_u32.. {
        let (rooms, peers) = fetch_healthz_counts(port).await;
        if rooms <= max_rooms && peers <= max_peers {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "healthz timeout: wanted rooms<={max_rooms} peers<={max_peers}, got {rooms}/{peers}"
            );
        }
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

async fn wait_for_healthz_counts(
    port: u16,
    want_rooms: usize,
    want_peers: usize,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    for attempt in 0_u32.. {
        let (rooms, peers) = fetch_healthz_counts(port).await;
        if rooms == want_rooms && peers == want_peers {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "healthz timeout: wanted rooms={want_rooms} peers={want_peers}, got {rooms}/{peers}"
            );
        }
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

async fn wait_for_room_join(
    port: u16,
    room_code: &str,
    display_name: Option<&str>,
    timeout: Duration,
    expect_empty_peers: bool,
) -> ServerMessage {
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
            panic!("timed out waiting to join room {room_code}");
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (rooms_before, peers_before) = fetch_healthz_counts(port).await;
        let mut joiner = connect_ws(port).await;
        send_client(
            &mut joiner,
            &ClientMessage::JoinRoom {
                room_code: room_code.into(),
                display_name: display_name.map(str::to_string),
                password: None,
                protocol_version: Some(PROTOCOL_VERSION),
            },
        )
        .await;
        let msg = tokio::time::timeout(Duration::from_millis(500), recv_server(&mut joiner))
            .await
            .expect("timed out waiting for join response");
        match msg {
            ServerMessage::RoomJoined { ref peers, .. } => {
                if expect_empty_peers && !peers.is_empty() {
                    drop(joiner);
                    wait_for_healthz_at_most(port, rooms_before, peers_before, remaining).await;
                    continue;
                }
                return msg;
            }
            ServerMessage::Error { ref code, .. }
                if code == "ROOM_ENDED" || code == "ROOM_FULL" || code == "RATE_LIMITED" =>
            {
                drop(joiner);
                wait_for_healthz_at_most(port, rooms_before, peers_before, remaining).await;
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            other => panic!("unexpected message while waiting for join: {other:?}"),
        }
    }
}

#[tokio::test]
async fn healthz_reports_status_rooms_peers_and_protocol_version() {
    let srv = spawn_test_server(SignalingConfig::default()).await;
    let port = srv.port();

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect tcp");
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write http request");

    let mut buf = String::new();
    stream
        .read_to_string(&mut buf)
        .await
        .expect("read http response");
    assert!(buf.starts_with("HTTP/1.1 200 OK"));
    let body = buf.split("\r\n\r\n").nth(1).expect("http body");
    let json: serde_json::Value = serde_json::from_str(body).expect("parse health json");
    assert_eq!(json["status"], "ok");
    assert_eq!(json["rooms"], 0);
    assert_eq!(json["peers"], 0);
    assert_eq!(json["protocolVersion"], PROTOCOL_VERSION);

    let mut alias = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect alias");
    alias
        .write_all(b"GET /health?probe=1 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write health alias");
    let mut alias_response = String::new();
    alias
        .read_to_string(&mut alias_response)
        .await
        .expect("read health alias");
    assert!(alias_response.starts_with("HTTP/1.1 200 OK"));

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn room_creation_password_already_in_room_and_capacity_limit() {
    let srv = spawn_test_server(SignalingConfig::default()).await;
    let port = srv.port();

    let mut host = connect_ws(port).await;
    send_client(
        &mut host,
        &ClientMessage::CreateRoom {
            display_name: Some("Host".into()),
            password: Some("segredo".into()),
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;

    let room_code = match recv_server(&mut host).await {
        ServerMessage::RoomCreated {
            room_code,
            display_name,
            protocol_version,
            ..
        } => {
            assert_eq!(display_name, "Host");
            assert_eq!(protocol_version, Some(PROTOCOL_VERSION));
            room_code
        }
        other => panic!("expected RoomCreated, got {other:?}"),
    };

    // Wrong password rejected
    let mut bad_pw = connect_ws(port).await;
    send_client(
        &mut bad_pw,
        &ClientMessage::JoinRoom {
            room_code: room_code.clone(),
            display_name: Some("Intruder".into()),
            password: Some("errada".into()),
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    match recv_server(&mut bad_pw).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "INVALID_PASSWORD"),
        other => panic!("expected INVALID_PASSWORD, got {other:?}"),
    }

    // Re-joining same room returns ALREADY_IN_ROOM
    send_client(
        &mut host,
        &ClientMessage::JoinRoom {
            room_code: room_code.clone(),
            display_name: None,
            password: Some("segredo".into()),
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    match recv_server(&mut host).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "ALREADY_IN_ROOM"),
        other => panic!("expected ALREADY_IN_ROOM, got {other:?}"),
    }

    // Fill room up to MAX_PARTICIPANTS
    let mut guests = Vec::new();
    for i in 2..=MAX_PARTICIPANTS {
        let mut guest = connect_ws(port).await;
        send_client(
            &mut guest,
            &ClientMessage::JoinRoom {
                room_code: room_code.clone(),
                display_name: None,
                password: Some("segredo".into()),
                protocol_version: Some(PROTOCOL_VERSION),
            },
        )
        .await;
        match recv_server(&mut guest).await {
            ServerMessage::RoomJoined {
                display_name,
                peers,
                ..
            } => {
                assert_eq!(display_name, format!("Participante {}", i - 1));
                assert_eq!(peers.len(), i - 1);
            }
            other => panic!("expected RoomJoined, got {other:?}"),
        }
        // Drain PeerJoined on host
        match recv_server(&mut host).await {
            ServerMessage::PeerJoined { .. } => {}
            other => panic!("expected PeerJoined on host, got {other:?}"),
        }
        guests.push(guest);
    }

    // 8th participant gets ROOM_FULL
    let mut extra = connect_ws(port).await;
    send_client(
        &mut extra,
        &ClientMessage::JoinRoom {
            room_code: room_code.clone(),
            display_name: Some("Extra".into()),
            password: Some("segredo".into()),
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    match recv_server(&mut extra).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "ROOM_FULL"),
        other => panic!("expected ROOM_FULL, got {other:?}"),
    }

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn relay_offer_answer_ice_stream_and_receiver_state_and_cleanup() {
    let srv = spawn_test_server(SignalingConfig::default()).await;
    let port = srv.port();

    let mut alice = connect_ws(port).await;
    send_client(
        &mut alice,
        &ClientMessage::CreateRoom {
            display_name: Some("Alice".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    let (room_code, alice_id) = match recv_server(&mut alice).await {
        ServerMessage::RoomCreated {
            room_code, peer_id, ..
        } => (room_code, peer_id),
        other => panic!("expected RoomCreated, got {other:?}"),
    };

    let mut bob = connect_ws(port).await;
    send_client(
        &mut bob,
        &ClientMessage::JoinRoom {
            room_code: room_code.clone(),
            display_name: Some("Bob".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    let bob_id = match recv_server(&mut bob).await {
        ServerMessage::RoomJoined { peer_id, peers, .. } => {
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0].peer_id, alice_id);
            peer_id
        }
        other => panic!("expected RoomJoined, got {other:?}"),
    };
    match recv_server(&mut alice).await {
        ServerMessage::PeerJoined { peer } => assert_eq!(peer.peer_id, bob_id),
        other => panic!("expected PeerJoined, got {other:?}"),
    }

    // Stream state broadcast
    send_client(
        &mut alice,
        &ClientMessage::StreamState { is_streaming: true },
    )
    .await;
    match recv_server(&mut bob).await {
        ServerMessage::PeerStreamState {
            peer_id,
            is_streaming,
        } => {
            assert_eq!(peer_id, alice_id);
            assert!(is_streaming);
        }
        other => panic!("expected PeerStreamState, got {other:?}"),
    }

    // Reenvio do mesmo stream-state (keepalive do cliente) não deve gerar
    // novo broadcast: a próxima mensagem do bob tem de ser o offer abaixo.
    send_client(
        &mut alice,
        &ClientMessage::StreamState { is_streaming: true },
    )
    .await;

    // Valid offer relay (alice -> bob, streamPeerId == alice_id)
    send_client(
        &mut alice,
        &ClientMessage::Offer {
            target_peer_id: bob_id.clone(),
            stream_peer_id: alice_id.clone(),
            sdp: SessionDescriptionPayload {
                sdp_type: SdpType::Offer,
                sdp: "v=0\r\noffer".into(),
            },
        },
    )
    .await;
    match recv_server(&mut bob).await {
        ServerMessage::Offer {
            from_peer_id,
            stream_peer_id,
            sdp,
        } => {
            assert_eq!(from_peer_id, alice_id);
            assert_eq!(stream_peer_id, alice_id);
            assert_eq!(sdp.sdp, "v=0\r\noffer");
        }
        other => panic!("expected Offer, got {other:?}"),
    }

    // Valid answer relay (bob -> alice, streamPeerId == alice_id)
    send_client(
        &mut bob,
        &ClientMessage::Answer {
            target_peer_id: alice_id.clone(),
            stream_peer_id: alice_id.clone(),
            sdp: SessionDescriptionPayload {
                sdp_type: SdpType::Answer,
                sdp: "v=0\r\nanswer".into(),
            },
        },
    )
    .await;
    match recv_server(&mut alice).await {
        ServerMessage::Answer {
            from_peer_id,
            stream_peer_id,
            sdp,
        } => {
            assert_eq!(from_peer_id, bob_id);
            assert_eq!(stream_peer_id, alice_id);
            assert_eq!(sdp.sdp, "v=0\r\nanswer");
        }
        other => panic!("expected Answer, got {other:?}"),
    }

    // Valid ICE relay & receiver-state relay
    send_client(
        &mut alice,
        &ClientMessage::IceCandidate {
            target_peer_id: bob_id.clone(),
            stream_peer_id: alice_id.clone(),
            candidate: IceCandidatePayload {
                candidate: "candidate:1 1 udp 1 127.0.0.1 9999 typ host".into(),
                sdp_mid: Some("0".into()),
                sdp_m_line_index: Some(0),
                username_fragment: None,
            },
        },
    )
    .await;
    match recv_server(&mut bob).await {
        ServerMessage::IceCandidate {
            from_peer_id,
            stream_peer_id,
            ..
        } => {
            assert_eq!(from_peer_id, alice_id);
            assert_eq!(stream_peer_id, alice_id);
        }
        other => panic!("expected IceCandidate, got {other:?}"),
    }

    send_client(
        &mut bob,
        &ClientMessage::ReceiverState {
            target_peer_id: alice_id.clone(),
            stream_peer_id: alice_id.clone(),
            receiving: false,
        },
    )
    .await;
    match recv_server(&mut alice).await {
        ServerMessage::ReceiverState {
            from_peer_id,
            stream_peer_id,
            receiving,
        } => {
            assert_eq!(from_peer_id, bob_id);
            assert_eq!(stream_peer_id, alice_id);
            assert!(!receiving);
        }
        other => panic!("expected ReceiverState, got {other:?}"),
    }

    // Invalid streamPeerId on offer (alice pretending to offer for bob's stream)
    send_client(
        &mut alice,
        &ClientMessage::Offer {
            target_peer_id: bob_id.clone(),
            stream_peer_id: bob_id.clone(),
            sdp: SessionDescriptionPayload {
                sdp_type: SdpType::Offer,
                sdp: "v=0".into(),
            },
        },
    )
    .await;
    match recv_server(&mut alice).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "INVALID_STREAM_PEER"),
        other => panic!("expected INVALID_STREAM_PEER, got {other:?}"),
    }

    // Target not found
    send_client(
        &mut alice,
        &ClientMessage::ReceiverState {
            target_peer_id: "nonexistent".into(),
            stream_peer_id: "nonexistent".into(),
            receiving: true,
        },
    )
    .await;
    match recv_server(&mut alice).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "TARGET_NOT_FOUND"),
        other => panic!("expected TARGET_NOT_FOUND, got {other:?}"),
    }

    // Bob leaves -> Alice gets PeerLeft
    send_client(&mut bob, &ClientMessage::LeaveRoom).await;
    match recv_server(&mut alice).await {
        ServerMessage::PeerLeft { peer_id } => assert_eq!(peer_id, bob_id),
        other => panic!("expected PeerLeft, got {other:?}"),
    }

    // Alice disconnects -> room is cleaned up (healthz shows 0 rooms)
    drop(alice);
    wait_for_healthz_counts(port, 0, 1, Duration::from_secs(2)).await;

    drop(bob);
    wait_for_healthz_counts(port, 0, 0, Duration::from_secs(2)).await;

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn unsupported_protocol_and_rate_limiting() {
    let srv = spawn_test_server(SignalingConfig {
        rate_limit: RateLimitConfig {
            capacity: 2.0,
            refill_per_second: 0.0,
            max_violations: 3,
        },
        ..Default::default()
    })
    .await;
    let port = srv.port();

    let mut client = connect_ws(port).await;

    // 1st token: unsupported protocol version
    send_client(
        &mut client,
        &ClientMessage::CreateRoom {
            display_name: None,
            password: None,
            protocol_version: Some(PROTOCOL_VERSION + 1),
        },
    )
    .await;
    match recv_server(&mut client).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "UNSUPPORTED_PROTOCOL"),
        other => panic!("expected UNSUPPORTED_PROTOCOL, got {other:?}"),
    }

    // 2nd token: leave-room (consumes remaining token)
    send_client(&mut client, &ClientMessage::LeaveRoom).await;

    // 3rd+4th+5th messages exceed capacity -> RATE_LIMITED then disconnect
    for _ in 0..3 {
        send_client(&mut client, &ClientMessage::LeaveRoom).await;
        match recv_server(&mut client).await {
            ServerMessage::Error { code, .. } => assert_eq!(code, "RATE_LIMITED"),
            other => panic!("expected RATE_LIMITED, got {other:?}"),
        }
    }

    // Connection should now close
    let next = tokio::time::timeout(Duration::from_secs(2), client.next())
        .await
        .expect("wait close");
    assert!(matches!(
        next,
        None | Some(Ok(WsMessage::Close(_))) | Some(Err(_))
    ));

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn connection_limits_use_forwarded_ip_only_when_trust_proxy_is_enabled() {
    let trusted = spawn_test_server(SignalingConfig {
        max_connections_per_ip: 1,
        trust_proxy: true,
        ..Default::default()
    })
    .await;

    let first = connect_ws_with_forwarded_for(trusted.port(), "203.0.113.1")
        .await
        .expect("first forwarded IP should connect");
    let same_ip = connect_ws_with_forwarded_for(trusted.port(), "203.0.113.1").await;
    assert!(matches!(
        same_ip,
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if response.status().as_u16() == 429
    ));
    let different_ip = connect_ws_with_forwarded_for(trusted.port(), "203.0.113.2").await;
    assert!(
        different_ip.is_ok(),
        "different forwarded IP should connect"
    );
    drop((first, different_ip));
    trusted.close().await.expect("close trusted server");

    let untrusted = spawn_test_server(SignalingConfig {
        max_connections_per_ip: 1,
        trust_proxy: false,
        ..Default::default()
    })
    .await;
    let first = connect_ws_with_forwarded_for(untrusted.port(), "203.0.113.1")
        .await
        .expect("first connection should connect");
    let other_forwarded_ip = connect_ws_with_forwarded_for(untrusted.port(), "203.0.113.2").await;
    assert!(matches!(
        other_forwarded_ip,
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if response.status().as_u16() == 429
    ));
    drop(first);
    untrusted.close().await.expect("close untrusted server");
}

#[tokio::test]
async fn join_attempts_are_limited_per_ip() {
    let srv = spawn_test_server(SignalingConfig {
        join_attempts_per_minute: 1,
        ..Default::default()
    })
    .await;
    let mut client = connect_ws(srv.port()).await;

    let join = |room_code: &str| ClientMessage::JoinRoom {
        room_code: room_code.into(),
        display_name: None,
        password: None,
        protocol_version: Some(PROTOCOL_VERSION),
    };
    send_client(&mut client, &join("SALA1")).await;
    assert!(matches!(
        recv_server(&mut client).await,
        ServerMessage::RoomJoined { .. }
    ));

    send_client(&mut client, &join("SALA2")).await;
    match recv_server(&mut client).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "RATE_LIMITED"),
        other => panic!("expected RATE_LIMITED, got {other:?}"),
    }

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn room_ended_by_explicit_leave_is_blocked_until_ttl_expires() {
    let srv = spawn_test_server(SignalingConfig {
        ended_room_ttl: Duration::from_millis(200),
        ..Default::default()
    })
    .await;
    let port = srv.port();

    let mut host = connect_ws(port).await;
    send_client(
        &mut host,
        &ClientMessage::CreateRoom {
            display_name: Some("Host".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    let room_code = match recv_server(&mut host).await {
        ServerMessage::RoomCreated { room_code, .. } => room_code,
        other => panic!("expected RoomCreated, got {other:?}"),
    };

    // Último participante encerra a sala com leave-room explícito.
    send_client(&mut host, &ClientMessage::LeaveRoom).await;

    let mut rejoiner = connect_ws(port).await;
    let join_msg = || ClientMessage::JoinRoom {
        room_code: room_code.clone(),
        display_name: Some("Rejoiner".into()),
        password: None,
        protocol_version: Some(PROTOCOL_VERSION),
    };
    send_client(&mut rejoiner, &join_msg()).await;
    match recv_server(&mut rejoiner).await {
        ServerMessage::Error { code, message } => {
            assert_eq!(code, "ROOM_ENDED");
            assert_eq!(
                message,
                "A sala foi encerrada. Crie ou entre em outra sala."
            );
        }
        other => panic!("expected ROOM_ENDED, got {other:?}"),
    }

    drop(rejoiner);
    match wait_for_room_join(
        port,
        &room_code,
        Some("Rejoiner"),
        Duration::from_millis(1_500),
        true,
    )
    .await
    {
        ServerMessage::RoomJoined {
            room_code: code,
            peers,
            ..
        } => {
            assert_eq!(code, room_code);
            assert!(peers.is_empty());
        }
        other => panic!("expected RoomJoined, got {other:?}"),
    }

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn room_abandoned_by_socket_close_is_not_blocked() {
    let srv = spawn_test_server(SignalingConfig::default()).await;
    let port = srv.port();

    let mut host = connect_ws(port).await;
    send_client(
        &mut host,
        &ClientMessage::CreateRoom {
            display_name: Some("Host".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    let room_code = match recv_server(&mut host).await {
        ServerMessage::RoomCreated { room_code, .. } => room_code,
        other => panic!("expected RoomCreated, got {other:?}"),
    };
    drop(host); // queda de conexão, não um encerramento deliberado

    match wait_for_room_join(
        port,
        &room_code,
        Some("Joiner"),
        Duration::from_secs(2),
        true,
    )
    .await
    {
        ServerMessage::RoomJoined {
            room_code: code, ..
        } => assert_eq!(code, room_code),
        other => panic!("expected RoomJoined, got {other:?}"),
    }

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn joining_an_ended_room_keeps_the_current_one() {
    let srv = spawn_test_server(SignalingConfig::default()).await;
    let port = srv.port();

    // Alice cria a sala A e a encerra sozinha (leave-room explícito).
    let mut alice = connect_ws(port).await;
    send_client(
        &mut alice,
        &ClientMessage::CreateRoom {
            display_name: Some("Alice".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    let room_a = match recv_server(&mut alice).await {
        ServerMessage::RoomCreated { room_code, .. } => room_code,
        other => panic!("expected RoomCreated, got {other:?}"),
    };
    send_client(&mut alice, &ClientMessage::LeaveRoom).await;

    // Bob entra na sala B (viva) e tenta trocar para a sala A encerrada.
    let mut bob = connect_ws(port).await;
    send_client(
        &mut bob,
        &ClientMessage::JoinRoom {
            room_code: "SALAB".into(),
            display_name: Some("Bob".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    let bob_id = match recv_server(&mut bob).await {
        ServerMessage::RoomJoined { peer_id, .. } => peer_id,
        other => panic!("expected RoomJoined, got {other:?}"),
    };

    send_client(
        &mut bob,
        &ClientMessage::JoinRoom {
            room_code: room_a.clone(),
            display_name: None,
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    match recv_server(&mut bob).await {
        ServerMessage::Error { code, .. } => assert_eq!(code, "ROOM_ENDED"),
        other => panic!("expected ROOM_ENDED, got {other:?}"),
    }

    // O join recusado não pode ter derrubado Bob da sala B.
    let mut carol = connect_ws(port).await;
    send_client(
        &mut carol,
        &ClientMessage::JoinRoom {
            room_code: "SALAB".into(),
            display_name: Some("Carol".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        },
    )
    .await;
    match recv_server(&mut carol).await {
        ServerMessage::RoomJoined { peers, .. } => {
            assert!(
                peers.iter().any(|p| p.peer_id == bob_id),
                "Bob deveria continuar na sala B: {peers:?}"
            );
        }
        other => panic!("expected RoomJoined, got {other:?}"),
    }

    srv.close().await.expect("close server");
}

#[tokio::test]
async fn ice_servers_endpoint_returns_stun_defaults() {
    let srv = spawn_test_server(SignalingConfig::default()).await;
    let port = srv.port();
    let res = reqwest::get(format!("http://127.0.0.1:{port}/api/ice-servers"))
        .await
        .expect("get ice servers");
    assert_eq!(
        res.headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("*"),
        "viewer web (outra origem) precisa de CORS para buscar TURN"
    );
    let body = res.text().await.expect("body");
    let arr: Vec<serde_json::Value> = serde_json::from_str(&body).expect("json array");
    assert!(!arr.is_empty());
    let first = arr[0].get("urls").and_then(|u| u.as_str()).unwrap_or("");
    assert!(first.starts_with("stun:"));
    srv.close().await.expect("close");
}
