use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;
use salinha_media::{AudioPlayer, OpusAudioDecoder};
use salinha_protocol::{
    normalize_room_code, sanitize_display_name, ClientMessage, ServerMessage, PROTOCOL_VERSION,
};
use salinha_rtc::{
    apply_relay_bitrate_cap, compute_outbound_video_encoding, prefetch_ice_servers_from_signaling,
    InboundVideoStats, QualityPreset, RoomRtcManager, RtcEvent, SignalingClient,
    SignalingClientConfig, SignalingClientHandle, SignalingEvent,
};
use tokio::sync::mpsc;

use crate::config::{load_peer_audio_map, parse_signaling_url};
use crate::peer_audio::{resolve_peer_audio_setting, PeerAudioSetting, PeerAudioSettingsMap};

use super::media_worker::{
    spawn_media_capture_worker, stop_local_stream, ActiveStreamWorker, PeerDecodeWorker,
};
use super::state::{
    apply_peer_audio, ActiveRoomJoin, ConnectionStatus, InternalMediaMsg, PeerRtcState,
    RemotePeerView, SessionCommand, SessionSnapshot, SharedVideoFrame,
};

/// Paridade com `AUTO_REJOIN_MAX_ATTEMPTS` do antigo cliente Electron: depois
/// deste número de tentativas contíguas de reconexão, o app desiste de
/// reentrar sozinho na sala — sem isso, uma queda longa (sono do notebook,
/// restart do servidor) mantém o usuário "preso" numa sala ressuscitada pelo
/// código.
const AUTO_REJOIN_MAX_ATTEMPTS: u32 = 10;

/// Decide se o loop de sessão deve desistir da reentrada automática.
fn should_give_up_auto_rejoin(attempt: u32, in_room: bool) -> bool {
    in_room && attempt > AUTO_REJOIN_MAX_ATTEMPTS
}

fn push_stream_encoding(
    worker: &ActiveStreamWorker,
    quality: QualityPreset,
    peer_count: usize,
    relay_active: bool,
) {
    let enc = apply_relay_bitrate_cap(
        compute_outbound_video_encoding(quality, peer_count),
        relay_active,
    );
    worker
        .target_bitrate
        .store(enc.max_bitrate, Ordering::Relaxed);
    worker.target_scale_thousandths.store(
        (enc.scale_resolution_down_by * 1000.0).round() as u32,
        Ordering::Relaxed,
    );
}

/// Desmonta a sessão de sala (LeaveRoom, ROOM_ENDED e desistência da
/// reentrada automática): para a mídia, encerra a sinalização e devolve o
/// snapshot ao lobby com a mensagem de status informada.
#[allow(clippy::too_many_arguments)]
fn teardown_room_session(
    stream_worker: &mut Option<ActiveStreamWorker>,
    sig_handle: &mut Option<SignalingClientHandle>,
    sig_rx: &mut Option<mpsc::Receiver<SignalingEvent>>,
    rtc_mgr: &mut Option<RoomRtcManager>,
    rtc_rx: &mut Option<mpsc::Receiver<RtcEvent>>,
    active_join: &mut Option<ActiveRoomJoin>,
    decode_workers: &mut HashMap<String, PeerDecodeWorker>,
    audio_decoders: &mut HashMap<String, OpusAudioDecoder>,
    hidden_peers: &mut HashSet<String>,
    peer_frames: &mut HashMap<String, Arc<Mutex<Option<SharedVideoFrame>>>>,
    session_audio: &mut HashMap<String, PeerAudioSetting>,
    local_preview_slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
    snapshot: &Arc<Mutex<SessionSnapshot>>,
    egui_ctx: &egui::Context,
    status_error: Option<String>,
    diagnostic: String,
) {
    if let Some(worker) = stream_worker.take() {
        worker.stop();
    }
    if let Some(handle) = sig_handle.take() {
        // No caso ROOM_ENDED o socket pode estar aberto: o leave-room é um
        // no-op seguro se o peer já não estiver em sala alguma.
        let _ = handle.send(ClientMessage::LeaveRoom);
        handle.disconnect();
    }
    *sig_rx = None;
    if let Some(mut mgr) = rtc_mgr.take() {
        mgr.close_all();
    }
    *rtc_rx = None;
    *active_join = None;
    decode_workers.clear();
    audio_decoders.clear();
    hidden_peers.clear();
    peer_frames.clear();
    session_audio.clear();
    if let Ok(mut preview) = local_preview_slot.lock() {
        *preview = None;
    }
    if let Ok(mut s) = snapshot.lock() {
        s.connection = ConnectionStatus::Disconnected;
        s.room_code = None;
        s.local_peer_id = None;
        s.peers.clear();
        s.is_streaming = false;
        s.status_error = status_error;
        s.push_diag(diagnostic);
    }
    egui_ctx.request_repaint();
}

pub(super) async fn run_session_loop(
    mut cmd_rx: mpsc::UnboundedReceiver<SessionCommand>,
    snapshot: Arc<Mutex<SessionSnapshot>>,
    egui_ctx: egui::Context,
) {
    let mut sig_handle: Option<SignalingClientHandle> = None;
    let mut sig_rx: Option<mpsc::Receiver<SignalingEvent>> = None;
    let mut rtc_mgr: Option<RoomRtcManager> = None;
    let mut rtc_rx: Option<mpsc::Receiver<RtcEvent>> = None;
    let mut active_join: Option<ActiveRoomJoin> = None;
    let mut current_quality = QualityPreset::P720F30;

    let (media_tx, mut media_rx) = mpsc::channel::<InternalMediaMsg>(64);
    let mut stream_worker: Option<ActiveStreamWorker> = None;

    let audio_player = match AudioPlayer::new() {
        Ok(player) => Some(player),
        Err(err) => {
            if let Ok(s) = snapshot.lock() {
                s.push_diag(format!("Áudio de saída indisponível: {err}"));
            }
            None
        }
    };
    let mut decode_workers: HashMap<String, PeerDecodeWorker> = HashMap::new();
    let mut audio_decoders: HashMap<String, OpusAudioDecoder> = HashMap::new();
    let mut hidden_peers: HashSet<String> = HashSet::new();
    let mut outbound_relay_peers: HashSet<String> = HashSet::new();
    let mut peer_frames: HashMap<String, Arc<Mutex<Option<SharedVideoFrame>>>> = HashMap::new();
    // Override de áudio da sessão atual (por peer_id). Precedência sobre o mapa
    // salvo por nome; peers novos sempre começam mutados (paridade Electron).
    let mut session_audio: HashMap<String, PeerAudioSetting> = HashMap::new();
    let mut saved_audio: PeerAudioSettingsMap = load_peer_audio_map();

    let local_preview_slot = {
        let guard = snapshot.lock().unwrap();
        Arc::clone(&guard.local_preview_slot)
    };

    // Keepalive de sinalização: provedores free-tier (ex.: Render) derrubam o
    // serviço após ~15 min sem mensagens de dados de entrada; ping/pong de
    // controle do WebSocket não contam. Reenviar o stream-state atual (o
    // servidor ignora se não mudou) mantém a conexão viva enquanto na sala.
    let mut signaling_keepalive = tokio::time::interval(std::time::Duration::from_secs(240));
    signaling_keepalive.tick().await;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(SessionCommand::JoinOrCreate {
                        signaling_url,
                        room_code,
                        display_name,
                        password,
                    }) => {
                        if let Some(worker) = stream_worker.take() {
                            worker.stop();
                        }
                        if let Some(mut mgr) = rtc_mgr.take() {
                            mgr.close_all();
                        }
                        rtc_rx = None;
                        decode_workers.clear();
                        audio_decoders.clear();
                        hidden_peers.clear();
                        peer_frames.clear();
                        session_audio.clear();
                        outbound_relay_peers.clear();

                        let prefetch_url = signaling_url.clone();
                        tokio::spawn(async move {
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(4),
                                prefetch_ice_servers_from_signaling(&prefetch_url),
                            )
                            .await;
                        });

                        if let Some(prev) = sig_handle.take() {
                            prev.disconnect();
                        }

                        let normalized_code = room_code
                            .as_deref()
                            .map(normalize_room_code)
                            .filter(|s| !s.is_empty());
                        let clean_name = sanitize_display_name(&display_name);
                        let clean_pw = password.and_then(|p| {
                            let t = p.trim().to_owned();
                            (!t.is_empty()).then_some(t)
                        });

                        active_join = Some(ActiveRoomJoin {
                            room_code: normalized_code,
                            display_name: clean_name.clone(),
                            password: clean_pw,
                        });

                        {
                            let mut s = snapshot.lock().unwrap();
                            s.connection = ConnectionStatus::Connecting;
                            s.status_error = None;
                            s.peers.clear();
                            s.room_code = None;
                            s.is_streaming = false;
                            let signaling_host = parse_signaling_url(&signaling_url)
                                .map(|parsed| parsed.host)
                                .unwrap_or_else(|| signaling_url.clone());
                            s.push_diag(format!("Conectando em {signaling_host}"));
                        }
                        egui_ctx.request_repaint();

                        let (handle, rx) = SignalingClient::connect(SignalingClientConfig::new(signaling_url));
                        sig_handle = Some(handle);
                        sig_rx = Some(rx);
                    }
                    Some(SessionCommand::LeaveRoom) => {
                        teardown_room_session(
                            &mut stream_worker,
                            &mut sig_handle,
                            &mut sig_rx,
                            &mut rtc_mgr,
                            &mut rtc_rx,
                            &mut active_join,
                            &mut decode_workers,
                            &mut audio_decoders,
                            &mut hidden_peers,
                            &mut peer_frames,
                            &mut session_audio,
                            &local_preview_slot,
                            &snapshot,
                            &egui_ctx,
                            None,
                            "Saiu da sala".into(),
                        );
                    }
                    Some(SessionCommand::StartStream {
                        source_id,
                        quality,
                        audio_mode,
                    }) => {
                        current_quality = quality;
                        if let Some(worker) = stream_worker.take() {
                            worker.stop();
                        }

                        let peer_count = snapshot.lock().unwrap().peers.len().max(1);
                        let encoding = apply_relay_bitrate_cap(
                            compute_outbound_video_encoding(quality, peer_count),
                            !outbound_relay_peers.is_empty(),
                        );
                        let stop_flag = Arc::new(AtomicBool::new(false));
                        let force_keyframe = Arc::new(AtomicBool::new(true));
                        let target_bitrate = Arc::new(std::sync::atomic::AtomicU32::new(encoding.max_bitrate));
                        let target_scale_thousandths = Arc::new(std::sync::atomic::AtomicU32::new(
                            (encoding.scale_resolution_down_by * 1000.0).round() as u32,
                        ));

                        let worker = spawn_media_capture_worker(
                            source_id.clone(),
                            quality,
                            audio_mode,
                            Arc::clone(&stop_flag),
                            Arc::clone(&force_keyframe),
                            Arc::clone(&target_bitrate),
                            Arc::clone(&target_scale_thousandths),
                            Arc::clone(&local_preview_slot),
                            media_tx.clone(),
                            egui_ctx.clone(),
                        );
                        stream_worker = Some(worker);

                        if let Some(mgr) = rtc_mgr.as_mut() {
                            mgr.set_streaming(true);
                        }
                        if let Some(handle) = sig_handle.as_ref() {
                            let _ = handle.send(ClientMessage::StreamState { is_streaming: true });
                        }
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.is_streaming = true;
                            s.quality = quality;
                            s.status_error = None;
                            s.push_diag(format!(
                                "Iniciou transmissão {} ({})",
                                quality.label(),
                                source_id
                            ));
                        }
                        egui_ctx.request_repaint();
                    }
                    Some(SessionCommand::StopStream) => {
                        stop_local_stream(
                            &mut stream_worker,
                            &mut rtc_mgr,
                            sig_handle.as_ref(),
                            &local_preview_slot,
                            &snapshot,
                            &egui_ctx,
                        );
                    }
                    Some(SessionCommand::SetQuality(q)) => {
                        current_quality = q;
                        if let Some(worker) = stream_worker.as_ref() {
                            let peer_count = snapshot.lock().unwrap().peers.len().max(1);
                            push_stream_encoding(
                                worker,
                                q,
                                peer_count,
                                !outbound_relay_peers.is_empty(),
                            );
                        }
                        let mut s = snapshot.lock().unwrap();
                        s.quality = q;
                    }
                    Some(SessionCommand::SetPeerHidden { peer_id, hidden }) => {
                        if hidden {
                            hidden_peers.insert(peer_id.clone());
                            decode_workers.remove(&peer_id);
                        } else {
                            hidden_peers.remove(&peer_id);
                        }
                        if let Some(handle) = sig_handle.as_ref() {
                            let _ = handle.send(ClientMessage::ReceiverState {
                                target_peer_id: peer_id.clone(),
                                stream_peer_id: peer_id.clone(),
                                receiving: !hidden,
                            });
                        }
                        {
                            let mut s = snapshot.lock().unwrap();
                            if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
                                p.hidden = hidden;
                            }
                        }
                        egui_ctx.request_repaint();
                    }
                    Some(SessionCommand::SetPeerAudio { peer_id, muted, volume }) => {
                        apply_peer_audio(
                            &snapshot,
                            audio_player.as_ref(),
                            &mut session_audio,
                            &mut saved_audio,
                            &peer_id,
                            muted,
                            volume,
                            true,
                            &egui_ctx,
                        );
                    }
                    Some(SessionCommand::SetPeerAudioPreview {
                        peer_id,
                        muted,
                        volume,
                    }) => {
                        apply_peer_audio(
                            &snapshot,
                            audio_player.as_ref(),
                            &mut session_audio,
                            &mut saved_audio,
                            &peer_id,
                            muted,
                            volume,
                            false,
                            &egui_ctx,
                        );
                    }
                    Some(SessionCommand::Shutdown) | None => {
                        if let Some(worker) = stream_worker.take() {
                            worker.stop();
                        }
                        decode_workers.clear();
                        if let Some(mut mgr) = rtc_mgr.take() {
                            mgr.close_all();
                        }
                        if let Some(handle) = sig_handle.take() {
                            handle.disconnect();
                        }
                        break;
                    }
                }
            }

            sig_ev = async {
                if let Some(rx) = sig_rx.as_mut() {
                    rx.recv().await
                } else {
                    std::future::pending::<Option<SignalingEvent>>().await
                }
            } => {
                match sig_ev {
                    Some(SignalingEvent::Connected) => {
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.connection = ConnectionStatus::Connected;
                            s.push_diag("WebSocket conectado à sinalização");
                        }
                        if let (Some(handle), Some(join)) = (sig_handle.as_ref(), active_join.as_ref()) {
                            let display_name = (!join.display_name.is_empty()).then(|| join.display_name.clone());
                            let msg = match &join.room_code {
                                Some(code) => ClientMessage::JoinRoom {
                                    room_code: code.clone(),
                                    display_name,
                                    password: join.password.clone(),
                                    protocol_version: Some(PROTOCOL_VERSION),
                                },
                                None => ClientMessage::CreateRoom {
                                    display_name,
                                    password: join.password.clone(),
                                    protocol_version: Some(PROTOCOL_VERSION),
                                },
                            };
                            let _ = handle.send(msg);
                        }
                        egui_ctx.request_repaint();
                    }
                    Some(SignalingEvent::Reconnecting { attempt, delay_ms }) => {
                        // Queda longa demais: desiste de reentrar sozinho na
                        // sala; o usuário só volta se pedir de novo.
                        let in_room = snapshot
                            .lock()
                            .map(|s| s.room_code.is_some())
                            .unwrap_or(false);
                        if should_give_up_auto_rejoin(attempt, in_room) {
                            teardown_room_session(
                                &mut stream_worker,
                                &mut sig_handle,
                                &mut sig_rx,
                                &mut rtc_mgr,
                                &mut rtc_rx,
                                &mut active_join,
                                &mut decode_workers,
                                &mut audio_decoders,
                                &mut hidden_peers,
                                &mut peer_frames,
                                &mut session_audio,
                                &local_preview_slot,
                                &snapshot,
                                &egui_ctx,
                                Some("Conexão com a sala perdida. Entre novamente quando quiser.".into()),
                                format!(
                                    "Reentrada automática interrompida após {} tentativas",
                                    attempt.saturating_sub(1)
                                ),
                            );
                        } else {
                            let mut s = snapshot.lock().unwrap();
                            s.connection = ConnectionStatus::Reconnecting { attempt, delay_ms };
                            s.push_diag(format!("Reconectando (#{attempt}) em {delay_ms}ms"));
                            egui_ctx.request_repaint();
                        }
                    }
                    Some(SignalingEvent::Disconnected) => {
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.connection = ConnectionStatus::Disconnected;
                        }
                        egui_ctx.request_repaint();
                    }
                    Some(SignalingEvent::Error(err)) => {
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.status_error = Some(err.clone());
                            s.push_diag(format!("Erro de sinalização: {err}"));
                        }
                        egui_ctx.request_repaint();
                    }
                    Some(SignalingEvent::Message(msg)) => {
                        match &msg {
                            ServerMessage::RoomCreated { room_code, peer_id, display_name, .. } => {
                                if let Some(join) = active_join.as_mut() {
                                    join.room_code = Some(room_code.clone());
                                }
                                let (mgr, rx) = RoomRtcManager::new(peer_id.clone());
                                rtc_mgr = Some(mgr);
                                rtc_rx = Some(rx);
                                {
                                    let mut s = snapshot.lock().unwrap();
                                    s.room_code = Some(room_code.clone());
                                    s.local_peer_id = Some(peer_id.clone());
                                    s.display_name = display_name.clone();
                                    s.peers.clear();
                                    s.status_error = None;
                                    s.push_diag(format!("Sala criada: {room_code}"));
                                }
                            }
                            ServerMessage::RoomJoined { room_code, peer_id, display_name, peers, .. } => {
                                if let Some(join) = active_join.as_mut() {
                                    join.room_code = Some(room_code.clone());
                                }
                                let (mut mgr, rx) = RoomRtcManager::new(peer_id.clone());
                                mgr.set_initial_peers(peers.iter().map(|p| p.peer_id.clone()));
                                if stream_worker.is_some() {
                                    mgr.set_streaming(true);
                                    if let Some(handle) = sig_handle.as_ref() {
                                        let _ = handle.send(ClientMessage::StreamState { is_streaming: true });
                                    }
                                }
                                rtc_mgr = Some(mgr);
                                rtc_rx = Some(rx);

                                // Reconexão gera peer_ids novos no servidor: workers,
                                // decodificadores e frames dos ids antigos ficam órfãos.
                                decode_workers.clear();
                                audio_decoders.clear();
                                peer_frames.clear();
                                hidden_peers.clear();
                                session_audio.clear();

                                let mut views = Vec::with_capacity(peers.len());
                                for p in peers {
                                    let slot = peer_frames
                                        .entry(p.peer_id.clone())
                                        .or_insert_with(|| Arc::new(Mutex::new(None)))
                                        .clone();
                                    let setting = resolve_peer_audio_setting(
                                        &session_audio,
                                        &saved_audio,
                                        &p.peer_id,
                                        &p.display_name,
                                    );
                                    session_audio.insert(p.peer_id.clone(), setting);
                                    if let Some(player) = audio_player.as_ref() {
                                        player.set_peer_muted(&p.peer_id, setting.muted);
                                        player.set_peer_volume(&p.peer_id, setting.volume);
                                    }
                                    views.push(RemotePeerView {
                                        peer_id: p.peer_id.clone(),
                                        display_name: p.display_name.clone(),
                                        is_streaming: p.is_streaming,
                                        hidden: hidden_peers.contains(&p.peer_id),
                                        muted: setting.muted,
                                        volume: setting.volume,
                                        rtc_state: PeerRtcState::default(),
                                        stats: InboundVideoStats::default(),
                                        frame_slot: slot,
                                    });
                                }
                                {
                                    let mut s = snapshot.lock().unwrap();
                                    s.room_code = Some(room_code.clone());
                                    s.local_peer_id = Some(peer_id.clone());
                                    s.display_name = display_name.clone();
                                    s.peers = views;
                                    s.status_error = None;
                                    s.push_diag(format!("Entrou na sala {room_code}"));
                                }
                            }
                            ServerMessage::PeerJoined { peer } => {
                                let slot = peer_frames
                                    .entry(peer.peer_id.clone())
                                    .or_insert_with(|| Arc::new(Mutex::new(None)))
                                    .clone();
                                {
                                    let mut s = snapshot.lock().unwrap();
                                    if !s.peers.iter().any(|p| p.peer_id == peer.peer_id) {
                                        let setting = resolve_peer_audio_setting(
                                            &session_audio,
                                            &saved_audio,
                                            &peer.peer_id,
                                            &peer.display_name,
                                        );
                                        session_audio.insert(peer.peer_id.clone(), setting);
                                        if let Some(player) = audio_player.as_ref() {
                                            player.set_peer_muted(&peer.peer_id, setting.muted);
                                            player.set_peer_volume(&peer.peer_id, setting.volume);
                                        }
                                        s.peers.push(RemotePeerView {
                                            peer_id: peer.peer_id.clone(),
                                            display_name: peer.display_name.clone(),
                                            is_streaming: peer.is_streaming,
                                            hidden: hidden_peers.contains(&peer.peer_id),
                                            muted: setting.muted,
                                            volume: setting.volume,
                                            rtc_state: PeerRtcState::default(),
                                            stats: InboundVideoStats::default(),
                                            frame_slot: slot,
                                        });
                                    }
                                    s.push_diag(format!("Participante entrou: {}", peer.display_name));
                                }
                                if let Some(worker) = stream_worker.as_ref() {
                                    let peer_count = snapshot.lock().unwrap().peers.len().max(1);
                                    push_stream_encoding(
                                        worker,
                                        current_quality,
                                        peer_count,
                                        !outbound_relay_peers.is_empty(),
                                    );
                                }
                            }
                            ServerMessage::PeerLeft { peer_id } => {
                                decode_workers.remove(peer_id);
                                audio_decoders.remove(peer_id);
                                hidden_peers.remove(peer_id);
                                peer_frames.remove(peer_id);
                                session_audio.remove(peer_id);
                                if let Some(player) = audio_player.as_ref() {
                                    player.remove_peer(peer_id);
                                }
                                {
                                    let mut s = snapshot.lock().unwrap();
                                    s.peers.retain(|p| &p.peer_id != peer_id);
                                    s.push_diag(format!("Participante saiu: {peer_id}"));
                                }
                                outbound_relay_peers.remove(peer_id);
                                if let Some(worker) = stream_worker.as_ref() {
                                    let peer_count = snapshot.lock().unwrap().peers.len().max(1);
                                    push_stream_encoding(
                                        worker,
                                        current_quality,
                                        peer_count,
                                        !outbound_relay_peers.is_empty(),
                                    );
                                }
                            }
                            ServerMessage::PeerStreamState { peer_id, is_streaming } => {
                                if !is_streaming {
                                    decode_workers.remove(peer_id);
                                    if let Some(slot) = peer_frames.get(peer_id) {
                                        if let Ok(mut g) = slot.lock() {
                                            *g = None;
                                        }
                                    }
                                }
                                {
                                    let mut s = snapshot.lock().unwrap();
                                    if let Some(p) = s.peers.iter_mut().find(|p| &p.peer_id == peer_id) {
                                        p.is_streaming = *is_streaming;
                                    }
                                }
                            }
                            ServerMessage::Error { code, message } => {
                                if code == "ROOM_ENDED" {
                                    // Sala encerrada deliberadamente no
                                    // servidor: volta ao lobby em vez de ficar
                                    // preso tentando reconstruir a sala.
                                    teardown_room_session(
                                        &mut stream_worker,
                                        &mut sig_handle,
                                        &mut sig_rx,
                                        &mut rtc_mgr,
                                        &mut rtc_rx,
                                        &mut active_join,
                                        &mut decode_workers,
                                        &mut audio_decoders,
                                        &mut hidden_peers,
                                        &mut peer_frames,
                                        &mut session_audio,
                                        &local_preview_slot,
                                        &snapshot,
                                        &egui_ctx,
                                        Some(message.clone()),
                                        format!("Erro [{code}]: {message}"),
                                    );
                                } else {
                                    let mut s = snapshot.lock().unwrap();
                                    s.status_error = Some(message.clone());
                                    s.push_diag(format!("Erro [{code}]: {message}"));
                                }
                            }
                            _ => {}
                        }
                        if let Some(mgr) = rtc_mgr.as_mut() {
                            mgr.handle_signaling_message(msg);
                        }
                        egui_ctx.request_repaint();
                    }
                    None => {
                        sig_rx = None;
                        {
                            let mut s = snapshot.lock().unwrap();
                            if !matches!(s.connection, ConnectionStatus::Disconnected) {
                                s.connection = ConnectionStatus::Disconnected;
                                if s.status_error.is_none() {
                                    s.status_error = Some(
                                        "Conexão com o servidor de sinalização encerrada inesperadamente."
                                            .into(),
                                    );
                                }
                            }
                        }
                        egui_ctx.request_repaint();
                    }
                }
            }

            rtc_ev = async {
                if let Some(rx) = rtc_rx.as_mut() {
                    rx.recv().await
                } else {
                    std::future::pending::<Option<RtcEvent>>().await
                }
            } => {
                match rtc_ev {
                    Some(RtcEvent::OutboundSignal(msg)) => {
                        if let Some(handle) = sig_handle.as_ref() {
                            let _ = handle.send(msg);
                        }
                    }
                    Some(RtcEvent::KeyframeRequested) => {
                        if let Some(worker) = stream_worker.as_ref() {
                            worker.force_keyframe.store(true, Ordering::Relaxed);
                        }
                    }
                    Some(RtcEvent::InboundVideo { peer_id, frame }) => {
                        if hidden_peers.contains(&peer_id) {
                            continue;
                        }
                        let slot = peer_frames
                            .entry(peer_id.clone())
                            .or_insert_with(|| Arc::new(Mutex::new(None)))
                            .clone();
                        let worker = decode_workers.entry(peer_id.clone()).or_insert_with(|| {
                            PeerDecodeWorker::spawn(
                                peer_id,
                                slot,
                                Arc::clone(&snapshot),
                                egui_ctx.clone(),
                            )
                        });
                        worker.push(frame);
                    }
                    Some(RtcEvent::InboundAudio { peer_id, frame }) => {
                        let Some(player) = audio_player.as_ref() else {
                            continue;
                        };
                        let decoder = match audio_decoders.entry(peer_id.clone()) {
                            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::hash_map::Entry::Vacant(e) => {
                                match OpusAudioDecoder::new() {
                                    Ok(dec) => e.insert(dec),
                                    Err(_) => continue,
                                }
                            }
                        };
                        if let Ok(pcm) = decoder.decode_packet(&frame.data) {
                            player.push_opus_pcm_48k_stereo(&peer_id, pcm);
                        }
                    }
                    Some(RtcEvent::InboundStats { peer_id, stats }) => {
                        {
                            let mut s = snapshot.lock().unwrap();
                            if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
                                let w = p.stats.width;
                                let h = p.stats.height;
                                p.stats = stats;
                                if p.stats.width == 0 {
                                    p.stats.width = w;
                                    p.stats.height = h;
                                }
                            }
                        }
                        egui_ctx.request_repaint();
                    }
                    Some(RtcEvent::Error { peer_id, message }) => {
                        let mut s = snapshot.lock().unwrap();
                        s.push_diag(format!(
                            "RTC [{}]: {message}",
                            peer_id.as_deref().unwrap_or("local")
                        ));
                        if let Some(peer_id) = peer_id.as_deref() {
                            if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
                                p.rtc_state = PeerRtcState::Failed;
                            }
                        }
                    }
                    Some(RtcEvent::PeerConnected { peer_id, outbound }) => {
                        let mut s = snapshot.lock().unwrap();
                        s.push_diag(format!(
                            "P2P conectado ({}): {peer_id}",
                            if outbound { "envio" } else { "recepção" }
                        ));
                        if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
                            p.rtc_state = PeerRtcState::Connected;
                        }
                        if outbound {
                            if let Some(worker) = stream_worker.as_ref() {
                                worker.force_keyframe.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                    Some(RtcEvent::PeerDisconnected { peer_id, outbound }) => {
                        let mut s = snapshot.lock().unwrap();
                        s.push_diag(format!(
                            "P2P desconectado ({}): {peer_id}",
                            if outbound { "envio" } else { "recepção" }
                        ));
                        if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
                            p.rtc_state = if outbound {
                                PeerRtcState::Connecting
                            } else {
                                PeerRtcState::Failed
                            };
                        }
                        if outbound {
                            outbound_relay_peers.remove(&peer_id);
                            if let Some(worker) = stream_worker.as_ref() {
                                let peer_count = s.peers.len().max(1);
                                drop(s);
                                push_stream_encoding(
                                    worker,
                                    current_quality,
                                    peer_count,
                                    !outbound_relay_peers.is_empty(),
                                );
                            }
                        }
                    }
                    Some(RtcEvent::IcePathSelected {
                        peer_id,
                        outbound,
                        local_kind,
                        remote_kind,
                        transport,
                        via_relay,
                    }) => {
                        let mut s = snapshot.lock().unwrap();
                        s.push_diag(format!(
                            "ICE {peer_id} ({}): local={local_kind} remote={remote_kind} transport={transport}{}",
                            if outbound { "envio" } else { "recepção" },
                            if via_relay { " via TURN" } else { "" },
                        ));
                    }
                    Some(RtcEvent::OutboundRelayPath { peer_id, active }) => {
                        if active {
                            outbound_relay_peers.insert(peer_id);
                        } else {
                            outbound_relay_peers.remove(&peer_id);
                        }
                        if let Some(worker) = stream_worker.as_ref() {
                            let peer_count = snapshot.lock().unwrap().peers.len().max(1);
                            push_stream_encoding(
                                worker,
                                current_quality,
                                peer_count,
                                !outbound_relay_peers.is_empty(),
                            );
                        }
                    }
                    None => {
                        rtc_rx = None;
                    }
                }
            }

            _ = signaling_keepalive.tick() => {
                if rtc_mgr.is_some() {
                    if let Some(handle) = sig_handle.as_ref() {
                        let _ = handle.send(ClientMessage::StreamState {
                            is_streaming: stream_worker.is_some(),
                        });
                    }
                }
            }

            media = media_rx.recv() => {
                match media {
                    Some(InternalMediaMsg::Video(frame)) => {
                        if let Some(mgr) = rtc_mgr.as_ref() {
                            mgr.broadcast_video_frame(frame);
                        }
                    }
                    Some(InternalMediaMsg::Audio(frame)) => {
                        if let Some(mgr) = rtc_mgr.as_ref() {
                            mgr.broadcast_audio_frame(frame);
                        }
                    }
                    Some(InternalMediaMsg::Error(msg)) => {
                        let mut s = snapshot.lock().unwrap();
                        s.status_error = Some(msg.clone());
                        s.push_diag(format!("Erro de mídia: {msg}"));
                    }
                    Some(InternalMediaMsg::StreamStopped(err_msg)) => {
                        if stream_worker.is_none() && rtc_mgr.is_none() {
                            // Eco tardio de thread de captura abandonada depois
                            // de encerrar a sessão: nada a fazer.
                            continue;
                        }
                        stop_local_stream(
                            &mut stream_worker,
                            &mut rtc_mgr,
                            sig_handle.as_ref(),
                            &local_preview_slot,
                            &snapshot,
                            &egui_ctx,
                        );
                        if let Some(msg) = err_msg {
                            let mut s = snapshot.lock().unwrap();
                            s.status_error = Some(msg.clone());
                            s.push_diag(format!("Captura encerrada: {msg}"));
                        }
                    }
                    None => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_rejoin_gives_up_only_in_room_after_the_cap() {
        assert!(!should_give_up_auto_rejoin(1, true));
        assert!(!should_give_up_auto_rejoin(AUTO_REJOIN_MAX_ATTEMPTS, true));
        assert!(should_give_up_auto_rejoin(
            AUTO_REJOIN_MAX_ATTEMPTS + 1,
            true
        ));
        assert!(!should_give_up_auto_rejoin(
            AUTO_REJOIN_MAX_ATTEMPTS + 1,
            false
        ));
    }
}
