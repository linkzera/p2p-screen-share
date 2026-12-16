//! Validação automatizada de interoperabilidade (SAL-25).
//!
//! Cobre o que é executável sem aparelhos físicos:
//! - malha Rust↔Rust com múltiplos transmissores simultâneos;
//! - pausa/retomada via `receiver-state` propagada pela sinalização, incluindo
//!   supressão real de mídia e pedido de keyframe ao retomar;
//! - aceitação de um offer no formato Android/libwebrtc (VP8/VP9 extras +
//!   H.264 Constrained Baseline + Opus) pelo `str0m`.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use salinha_protocol::{
    ClientMessage, SdpType, ServerMessage, SessionDescriptionPayload, PROTOCOL_VERSION,
};
use salinha_rtc::{
    EncodedAudioFrame, EncodedVideoFrame, RoomRtcManager, RtcEvent, SignalingClient,
    SignalingClientConfig, SignalingClientHandle, SignalingEvent,
};
use salinha_signaling::{start_server, SignalingConfig};
use tokio::sync::{mpsc, oneshot};

enum Cmd {
    SetStreaming(bool),
    BroadcastVideo(Arc<EncodedVideoFrame>),
    BroadcastAudio(Arc<EncodedAudioFrame>),
    IsPeerPaused {
        peer_id: String,
        reply: oneshot::Sender<bool>,
    },
    Close,
}

#[derive(Debug)]
enum PeerEvent {
    Connected,
    Video {
        from: String,
    },
    Audio {
        from: String,
    },
    KeyframeRequested,
    Error {
        peer_id: Option<String>,
        message: String,
    },
}

struct PeerHandle {
    id: String,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    events: mpsc::UnboundedReceiver<PeerEvent>,
}

fn spawn_peer(
    id: String,
    sig: SignalingClientHandle,
    mut sig_rx: mpsc::Receiver<SignalingEvent>,
    mut rtc: RoomRtcManager,
    mut rtc_rx: mpsc::Receiver<RtcEvent>,
) -> PeerHandle {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    let (events_tx, events_rx) = mpsc::unbounded_channel::<PeerEvent>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                ev = sig_rx.recv() => {
                    match ev {
                        Some(SignalingEvent::Message(msg)) => rtc.handle_signaling_message(msg),
                        Some(_) => {}
                        None => break,
                    }
                }
                ev = rtc_rx.recv() => {
                    match ev {
                        Some(RtcEvent::OutboundSignal(msg)) => {
                            let _ = sig.send(msg);
                        }
                        Some(RtcEvent::PeerConnected { .. }) => {
                            let _ = events_tx.send(PeerEvent::Connected);
                        }
                        Some(RtcEvent::InboundVideo { peer_id, .. }) => {
                            let _ = events_tx.send(PeerEvent::Video { from: peer_id });
                        }
                        Some(RtcEvent::InboundAudio { peer_id, .. }) => {
                            let _ = events_tx.send(PeerEvent::Audio { from: peer_id });
                        }
                        Some(RtcEvent::KeyframeRequested) => {
                            let _ = events_tx.send(PeerEvent::KeyframeRequested);
                        }
                        Some(RtcEvent::Error { peer_id, message }) => {
                            let _ = events_tx.send(PeerEvent::Error { peer_id, message });
                        }
                        Some(_) => {}
                        None => {}
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(Cmd::SetStreaming(streaming)) => rtc.set_streaming(streaming),
                        Some(Cmd::BroadcastVideo(frame)) => rtc.broadcast_video_frame(frame),
                        Some(Cmd::BroadcastAudio(frame)) => rtc.broadcast_audio_frame(frame),
                        Some(Cmd::IsPeerPaused { peer_id, reply }) => {
                            let _ = reply.send(rtc.is_peer_paused(&peer_id));
                        }
                        Some(Cmd::Close) | None => {
                            rtc.close_all();
                            sig.disconnect();
                            break;
                        }
                    }
                }
            }
        }
    });

    PeerHandle {
        id,
        cmd_tx,
        events: events_rx,
    }
}

async fn connect_signaling(url: &str) -> (SignalingClientHandle, mpsc::Receiver<SignalingEvent>) {
    let (handle, mut rx) = SignalingClient::connect(SignalingClientConfig::new(url));
    let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("timeout conectando sinalização");
    assert!(
        matches!(ev, Some(SignalingEvent::Connected)),
        "esperado Connected, veio {ev:?}"
    );
    (handle, rx)
}

async fn create_room(
    sig: &SignalingClientHandle,
    sig_rx: &mut mpsc::Receiver<SignalingEvent>,
    name: &str,
) -> (String, String) {
    sig.send(ClientMessage::CreateRoom {
        display_name: Some(name.into()),
        password: None,
        protocol_version: Some(PROTOCOL_VERSION),
    })
    .unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(3), sig_rx.recv())
            .await
            .expect("timeout criando sala")
        {
            Some(SignalingEvent::Message(ServerMessage::RoomCreated {
                room_code,
                peer_id,
                ..
            })) => return (room_code, peer_id),
            Some(SignalingEvent::Message(ServerMessage::Error { code, message })) => {
                panic!("erro criando sala: {code} {message}")
            }
            Some(_) => {}
            None => panic!("canal de sinalização fechou ao criar sala"),
        }
    }
}

async fn join_room(
    sig: &SignalingClientHandle,
    sig_rx: &mut mpsc::Receiver<SignalingEvent>,
    room_code: &str,
    name: &str,
) -> String {
    sig.send(ClientMessage::JoinRoom {
        room_code: room_code.to_owned(),
        display_name: Some(name.into()),
        password: None,
        protocol_version: Some(PROTOCOL_VERSION),
    })
    .unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(3), sig_rx.recv())
            .await
            .expect("timeout entrando na sala")
        {
            Some(SignalingEvent::Message(ServerMessage::RoomJoined { peer_id, .. })) => {
                return peer_id;
            }
            Some(SignalingEvent::Message(ServerMessage::Error { code, message })) => {
                panic!("erro entrando na sala: {code} {message}")
            }
            Some(_) => {}
            None => panic!("canal de sinalização fechou ao entrar na sala"),
        }
    }
}

fn video_frame() -> Arc<EncodedVideoFrame> {
    Arc::new(EncodedVideoFrame {
        timestamp_us: 33_333,
        is_keyframe: true,
        data: Arc::from([0x00_u8, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21]),
    })
}

fn audio_frame() -> Arc<EncodedAudioFrame> {
    Arc::new(EncodedAudioFrame {
        timestamp_us: 20_000,
        data: Arc::from([0xF8_u8, 0xFF, 0xFE]),
    })
}

#[derive(Default)]
struct Received {
    video: HashSet<(String, String)>,
    audio: HashSet<(String, String)>,
    keyframe_requested: bool,
}

fn drain_events(peer: &mut PeerHandle, received: &mut Received) -> usize {
    let mut count = 0;
    while let Ok(ev) = peer.events.try_recv() {
        count += 1;
        match ev {
            PeerEvent::Video { from } => {
                received.video.insert((peer.id.clone(), from));
            }
            PeerEvent::Audio { from } => {
                received.audio.insert((peer.id.clone(), from));
            }
            PeerEvent::KeyframeRequested => received.keyframe_requested = true,
            PeerEvent::Error { peer_id, message } => {
                panic!("erro RTC em {:?}: {message}", peer_id)
            }
            PeerEvent::Connected => {}
        }
    }
    count
}

async fn is_peer_paused(peer: &PeerHandle, target: &str) -> bool {
    let (reply_tx, reply_rx) = oneshot::channel();
    peer.cmd_tx
        .send(Cmd::IsPeerPaused {
            peer_id: target.to_owned(),
            reply: reply_tx,
        })
        .expect("peer task ativa");
    tokio::time::timeout(Duration::from_secs(1), reply_rx)
        .await
        .expect("timeout consultando pausa")
        .expect("reply")
}

#[tokio::test]
async fn rust_peers_multistream_and_receiver_state_pause_resume() {
    let srv = start_server(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        SignalingConfig::default(),
    )
    .await
    .expect("start signaling");
    let url = format!("ws://127.0.0.1:{}", srv.port());

    let (alice_sig, mut alice_sig_rx) = connect_signaling(&url).await;
    let (room_code, alice_id) = create_room(&alice_sig, &mut alice_sig_rx, "Alice").await;

    let (bob_sig, mut bob_sig_rx) = connect_signaling(&url).await;
    let bob_id = join_room(&bob_sig, &mut bob_sig_rx, &room_code, "Bob").await;

    let (carol_sig, mut carol_sig_rx) = connect_signaling(&url).await;
    let carol_id = join_room(&carol_sig, &mut carol_sig_rx, &room_code, "Carol").await;

    let (mut alice_rtc, alice_rtc_rx) = RoomRtcManager::new(alice_id.clone());
    alice_rtc.set_initial_peers([bob_id.clone(), carol_id.clone()]);
    let (mut bob_rtc, bob_rtc_rx) = RoomRtcManager::new(bob_id.clone());
    bob_rtc.set_initial_peers([alice_id.clone(), carol_id.clone()]);
    let (mut carol_rtc, carol_rtc_rx) = RoomRtcManager::new(carol_id.clone());
    carol_rtc.set_initial_peers([alice_id.clone(), bob_id.clone()]);

    let mut alice = spawn_peer(
        alice_id.clone(),
        alice_sig.clone(),
        alice_sig_rx,
        alice_rtc,
        alice_rtc_rx,
    );
    let mut bob = spawn_peer(
        bob_id.clone(),
        bob_sig.clone(),
        bob_sig_rx,
        bob_rtc,
        bob_rtc_rx,
    );
    let mut carol = spawn_peer(
        carol_id.clone(),
        carol_sig.clone(),
        carol_sig_rx,
        carol_rtc,
        carol_rtc_rx,
    );

    // Dois transmissores simultâneos: Alice e Carol.
    alice.cmd_tx.send(Cmd::SetStreaming(true)).unwrap();
    carol.cmd_tx.send(Cmd::SetStreaming(true)).unwrap();

    let mut received = Received::default();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        drain_events(&mut alice, &mut received);
        drain_events(&mut bob, &mut received);
        drain_events(&mut carol, &mut received);

        let bob_has_both = [&alice_id, &carol_id].iter().all(|sender| {
            received
                .video
                .contains(&(bob_id.clone(), (*sender).clone()))
                && received
                    .audio
                    .contains(&(bob_id.clone(), (*sender).clone()))
        });
        let alice_has_carol = received
            .video
            .contains(&(alice_id.clone(), carol_id.clone()))
            && received
                .audio
                .contains(&(alice_id.clone(), carol_id.clone()));
        if bob_has_both && alice_has_carol {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "timeout aguardando multi-stream: video={:?} audio={:?}",
                received.video, received.audio
            );
        }

        alice
            .cmd_tx
            .send(Cmd::BroadcastVideo(video_frame()))
            .unwrap();
        alice
            .cmd_tx
            .send(Cmd::BroadcastAudio(audio_frame()))
            .unwrap();
        carol
            .cmd_tx
            .send(Cmd::BroadcastVideo(video_frame()))
            .unwrap();
        carol
            .cmd_tx
            .send(Cmd::BroadcastAudio(audio_frame()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Bob oculta o stream de Alice via sinalização; Alice deve pausar o envio
    // apenas para Bob, mantendo a transmissão para Carol.
    bob_sig
        .send(ClientMessage::ReceiverState {
            target_peer_id: alice_id.clone(),
            stream_peer_id: alice_id.clone(),
            receiving: false,
        })
        .unwrap();
    let pause_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !is_peer_paused(&alice, &bob_id).await {
        assert!(
            tokio::time::Instant::now() < pause_deadline,
            "receiver-state de pausa não chegou em Alice"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Drena mídia que já estava em voo antes do SetPaused.
    let drain_deadline = tokio::time::Instant::now() + Duration::from_millis(80);
    while tokio::time::Instant::now() < drain_deadline {
        drain_events(&mut alice, &mut received);
        drain_events(&mut bob, &mut received);
        drain_events(&mut carol, &mut received);
        if tokio::time::Instant::now() >= drain_deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drain_events(&mut alice, &mut received);
    drain_events(&mut bob, &mut received);
    drain_events(&mut carol, &mut received);

    let before_alice_video = received.video.contains(&(bob_id.clone(), alice_id.clone()));
    let before_alice_audio = received.audio.contains(&(bob_id.clone(), alice_id.clone()));
    let before_carol_video = received.video.contains(&(bob_id.clone(), carol_id.clone()));
    let before_carol_audio = received.audio.contains(&(bob_id.clone(), carol_id.clone()));

    // Zera o rastreamento de mídia recebida para detectar apenas novos eventos.
    received.video.clear();
    received.audio.clear();
    let window = tokio::time::Instant::now() + Duration::from_millis(200);
    while tokio::time::Instant::now() < window {
        alice
            .cmd_tx
            .send(Cmd::BroadcastVideo(video_frame()))
            .unwrap();
        alice
            .cmd_tx
            .send(Cmd::BroadcastAudio(audio_frame()))
            .unwrap();
        carol
            .cmd_tx
            .send(Cmd::BroadcastVideo(video_frame()))
            .unwrap();
        carol
            .cmd_tx
            .send(Cmd::BroadcastAudio(audio_frame()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        drain_events(&mut alice, &mut received);
        drain_events(&mut bob, &mut received);
        drain_events(&mut carol, &mut received);
    }
    assert!(before_alice_video && before_alice_audio && before_carol_video && before_carol_audio);
    assert!(
        !received.video.contains(&(bob_id.clone(), alice_id.clone())),
        "Bob não deveria receber vídeo de Alice pausada"
    );
    assert!(
        !received.audio.contains(&(bob_id.clone(), alice_id.clone())),
        "Bob não deveria receber áudio de Alice pausada"
    );
    assert!(
        received.video.contains(&(bob_id.clone(), carol_id.clone()))
            && received.audio.contains(&(bob_id.clone(), carol_id.clone())),
        "pausa de Alice não pode afetar o stream de Carol"
    );

    // Retomar: Alice deve voltar a enviar e emitir KeyframeRequested.
    received.keyframe_requested = false;
    bob_sig
        .send(ClientMessage::ReceiverState {
            target_peer_id: alice_id.clone(),
            stream_peer_id: alice_id.clone(),
            receiving: true,
        })
        .unwrap();
    let resume_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while is_peer_paused(&alice, &bob_id).await {
        assert!(
            tokio::time::Instant::now() < resume_deadline,
            "receiver-state de retomada não chegou em Alice"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    received.video.clear();
    received.audio.clear();
    let resume_window = tokio::time::Instant::now() + Duration::from_secs(2);
    while !(received.video.contains(&(bob_id.clone(), alice_id.clone()))
        && received.audio.contains(&(bob_id.clone(), alice_id.clone()))
        && received.keyframe_requested)
    {
        assert!(
            tokio::time::Instant::now() < resume_window,
            "timeout aguardando retomada: video={:?} audio={:?} keyframe={}",
            received.video,
            received.audio,
            received.keyframe_requested
        );
        alice
            .cmd_tx
            .send(Cmd::BroadcastVideo(video_frame()))
            .unwrap();
        alice
            .cmd_tx
            .send(Cmd::BroadcastAudio(audio_frame()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        drain_events(&mut alice, &mut received);
        drain_events(&mut bob, &mut received);
        drain_events(&mut carol, &mut received);
    }

    let _ = alice.cmd_tx.send(Cmd::Close);
    let _ = bob.cmd_tx.send(Cmd::Close);
    let _ = carol.cmd_tx.send(Cmd::Close);
    tokio::task::yield_now().await;
    alice_sig.disconnect();
    bob_sig.disconnect();
    carol_sig.disconnect();
    srv.close().await.expect("close signaling");
}

/// Converte um offer do `str0m` em um offer representativo do libwebrtc
/// Android: adiciona VP8/VP9 na frente da lista de codecs de vídeo (como o
/// `SdpH264Helper.preferH264` reordena H.264 primeiro, mas o WebRTC Android
/// ainda anuncia VP8/VP9) mantendo H.264 Constrained Baseline e Opus.
fn android_shaped_offer(rust_offer: &str) -> String {
    let eol = if rust_offer.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<String> = rust_offer.split(eol).map(str::to_owned).collect();
    let video_idx = lines
        .iter()
        .position(|l| l.starts_with("m=video "))
        .expect("m=video");
    let mut used = HashSet::new();
    for line in lines.iter().filter(|l| l.starts_with("a=rtpmap:")) {
        if let Some(pt) = line
            .strip_prefix("a=rtpmap:")
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|pt| pt.parse::<u8>().ok())
        {
            used.insert(pt);
        }
    }
    let mut extras = (96u8..=127u8).filter(|pt| !used.contains(pt));
    let vp8 = extras.next().expect("pt VP8 livre");
    let vp9 = extras.next().expect("pt VP9 livre");

    let m_line = &lines[video_idx];
    let mut parts: Vec<&str> = m_line.split_whitespace().collect();
    let mut new_payloads = vec![vp8.to_string(), vp9.to_string()];
    new_payloads.extend(parts[3..].iter().map(|s| (*s).to_owned()));
    let new_m_line = format!(
        "{} {} {} {}",
        parts[0],
        parts[1],
        parts[2],
        new_payloads.join(" ")
    );
    parts.clear();
    lines[video_idx] = new_m_line;

    let insert_at = lines
        .iter()
        .enumerate()
        .skip(video_idx + 1)
        .find(|(_, l)| l.starts_with("a=mid:"))
        .map(|(i, _)| i + 1)
        .unwrap_or(video_idx + 1);
    let extra_lines = vec![
        format!("a=rtpmap:{vp8} VP8/90000"),
        format!("a=rtcp-fb:{vp8} nack"),
        format!("a=rtcp-fb:{vp8} nack pli"),
        format!("a=rtpmap:{vp9} VP9/90000"),
        format!("a=rtcp-fb:{vp9} nack"),
        format!("a=rtcp-fb:{vp9} nack pli"),
    ];
    for (offset, line) in extra_lines.into_iter().enumerate() {
        lines.insert(insert_at + offset, line);
    }

    lines.join(eol)
}

#[tokio::test]
async fn rust_rtc_accepts_android_shaped_offer_with_h264_and_opus() {
    let (mut alice, mut alice_rx) = RoomRtcManager::new("alice");
    alice.set_initial_peers(["bob".to_owned()]);
    alice.set_streaming(true);

    let mut offer_sdp = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while offer_sdp.is_none() {
        let ev = tokio::time::timeout_at(deadline, alice_rx.recv())
            .await
            .expect("timeout aguardando offer")
            .expect("canal RTC fechou");
        if let RtcEvent::OutboundSignal(ClientMessage::Offer { sdp, .. }) = ev {
            offer_sdp = Some(sdp.sdp);
        }
    }
    let rust_offer = offer_sdp.expect("offer");
    assert!(rust_offer.contains("H264/90000"));
    assert!(rust_offer.to_ascii_lowercase().contains("opus/48000/2"));
    let android_like = android_shaped_offer(&rust_offer);
    assert!(android_like.contains("VP8/90000"));
    assert!(android_like.contains("VP9/90000"));
    alice.close_all();

    let (mut bob, mut bob_rx) = RoomRtcManager::new("bob");
    bob.handle_signaling_message(ServerMessage::Offer {
        from_peer_id: "android".into(),
        stream_peer_id: "android".into(),
        sdp: SessionDescriptionPayload {
            sdp_type: SdpType::Offer,
            sdp: android_like,
        },
    });

    let mut answer_sdp = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while answer_sdp.is_none() {
        let ev = tokio::time::timeout_at(deadline, bob_rx.recv())
            .await
            .expect("timeout aguardando answer")
            .expect("canal RTC fechou");
        match ev {
            RtcEvent::OutboundSignal(ClientMessage::Answer { sdp, .. }) => {
                answer_sdp = Some(sdp.sdp);
            }
            RtcEvent::Error { message, .. } => panic!("erro aceitando offer: {message}"),
            _ => {}
        }
    }
    let answer = answer_sdp.expect("answer");
    assert!(answer.contains("H264/90000"), "answer sem H.264: {answer}");
    assert!(
        answer.to_ascii_lowercase().contains("opus/48000/2"),
        "answer sem Opus: {answer}"
    );
    bob.close_all();
}
