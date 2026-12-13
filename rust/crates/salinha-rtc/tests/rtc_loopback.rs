use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use salinha_protocol::{ClientMessage, ServerMessage, PROTOCOL_VERSION};
use salinha_rtc::{
    EncodedAudioFrame, EncodedVideoFrame, RoomRtcManager, RtcEvent, SignalingClient,
    SignalingClientConfig, SignalingEvent,
};
use salinha_signaling::{start_server, SignalingConfig};

#[tokio::test]
async fn rtc_loopback_transfers_video_and_audio_over_str0m() {
    let srv = start_server(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        SignalingConfig::default(),
    )
    .await
    .expect("start signaling");
    let url = format!("ws://127.0.0.1:{}", srv.port());

    let (alice_sig, mut alice_sig_rx) =
        SignalingClient::connect(SignalingClientConfig::new(url.clone()));
    let (bob_sig, mut bob_sig_rx) = SignalingClient::connect(SignalingClientConfig::new(url));

    // Wait for both clients to connect
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), alice_sig_rx.recv())
            .await
            .unwrap(),
        Some(SignalingEvent::Connected)
    ));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), bob_sig_rx.recv())
            .await
            .unwrap(),
        Some(SignalingEvent::Connected)
    ));

    // Alice creates room
    alice_sig
        .send(ClientMessage::CreateRoom {
            display_name: Some("Alice".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        })
        .unwrap();

    let (room_code, alice_id) =
        match tokio::time::timeout(Duration::from_secs(3), alice_sig_rx.recv())
            .await
            .unwrap()
        {
            Some(SignalingEvent::Message(ServerMessage::RoomCreated {
                room_code,
                peer_id,
                ..
            })) => (room_code, peer_id),
            other => panic!("expected RoomCreated, got {other:?}"),
        };

    // Bob joins room
    bob_sig
        .send(ClientMessage::JoinRoom {
            room_code,
            display_name: Some("Bob".into()),
            password: None,
            protocol_version: Some(PROTOCOL_VERSION),
        })
        .unwrap();

    let bob_id = match tokio::time::timeout(Duration::from_secs(3), bob_sig_rx.recv())
        .await
        .unwrap()
    {
        Some(SignalingEvent::Message(ServerMessage::RoomJoined { peer_id, peers, .. })) => {
            assert_eq!(peers.len(), 1);
            peer_id
        }
        other => panic!("expected RoomJoined, got {other:?}"),
    };

    let (mut alice_rtc, mut alice_rtc_rx) = RoomRtcManager::new(alice_id.clone());
    let (mut bob_rtc, mut bob_rtc_rx) = RoomRtcManager::new(bob_id.clone());

    alice_rtc.set_initial_peers([bob_id.clone()]);
    bob_rtc.set_initial_peers([alice_id.clone()]);

    // Alice starts streaming -> triggers Offer -> Bob Answer -> DTLS/ICE connect
    alice_rtc.set_streaming(true);

    let mut alice_connected = false;
    let mut bob_connected = false;
    let mut sent_media = false;
    let mut got_video = false;
    let mut got_audio = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !(got_video && got_audio) {
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "timed out: alice_connected={alice_connected}, bob_connected={bob_connected}, sent_media={sent_media}, got_video={got_video}, got_audio={got_audio}"
            );
        }

        if alice_connected && bob_connected && !sent_media {
            sent_media = true;
            // Minimal valid Annex-B H.264 IDR NAL (type 5) + Opus frame
            let video = Arc::new(EncodedVideoFrame {
                timestamp_us: 33_333,
                is_keyframe: true,
                data: Arc::from([0x00_u8, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21]),
            });
            let audio = Arc::new(EncodedAudioFrame {
                timestamp_us: 20_000,
                data: Arc::from([0xF8_u8, 0xFF, 0xFE]),
            });
            alice_rtc.broadcast_video_frame(video);
            alice_rtc.broadcast_audio_frame(audio);
        }

        tokio::select! {
            ev = alice_sig_rx.recv() => {
                if let Some(SignalingEvent::Message(msg)) = ev {
                    alice_rtc.handle_signaling_message(msg);
                }
            }
            ev = bob_sig_rx.recv() => {
                if let Some(SignalingEvent::Message(msg)) = ev {
                    bob_rtc.handle_signaling_message(msg);
                }
            }
            ev = alice_rtc_rx.recv() => {
                match ev {
                    Some(RtcEvent::OutboundSignal(msg)) => {
                        alice_sig.send(msg).unwrap();
                    }
                    Some(RtcEvent::PeerConnected { outbound: true, .. }) => {
                        alice_connected = true;
                    }
                    _ => {}
                }
            }
            ev = bob_rtc_rx.recv() => {
                match ev {
                    Some(RtcEvent::OutboundSignal(msg)) => {
                        bob_sig.send(msg).unwrap();
                    }
                    Some(RtcEvent::PeerConnected { outbound: false, .. }) => {
                        bob_connected = true;
                    }
                    Some(RtcEvent::InboundVideo { peer_id, frame }) => {
                        assert_eq!(peer_id, alice_id);
                        assert!(!frame.data.is_empty());
                        got_video = true;
                    }
                    Some(RtcEvent::InboundAudio { peer_id, frame }) => {
                        assert_eq!(peer_id, alice_id);
                        assert_eq!(&*frame.data, &[0xF8, 0xFF, 0xFE]);
                        got_audio = true;
                    }
                    _ => {}
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }

    // Test receiver-state pausing for a single peer
    alice_rtc.handle_receiver_state(&bob_id, &alice_id, false);
    assert!(alice_rtc.is_peer_paused(&bob_id));
    alice_rtc.handle_receiver_state(&bob_id, &alice_id, true);
    assert!(!alice_rtc.is_peer_paused(&bob_id));

    alice_rtc.close_all();
    bob_rtc.close_all();
    alice_sig.disconnect();
    bob_sig.disconnect();
    srv.close().await.expect("close signaling");
}
