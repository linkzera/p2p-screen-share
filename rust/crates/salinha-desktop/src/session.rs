use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use salinha_media::{
    fit_even_dimensions, rgba_to_i420_scaled, start_screen_capture, AudioCapture, AudioCaptureMode,
    AudioPlayer, CaptureHandle, H264Decoder, H264Encoder, I420Buffer, OpusAudioDecoder,
    OpusAudioEncoder, RawRgbaFrame,
};
use salinha_protocol::{
    normalize_room_code, sanitize_display_name, ClientMessage, ServerMessage, PROTOCOL_VERSION,
};
use salinha_rtc::{
    compute_outbound_video_encoding, EncodedAudioFrame, EncodedVideoFrame, InboundVideoStats,
    QualityPreset, RoomRtcManager, RtcEvent, SignalingClient, SignalingClientConfig,
    SignalingClientHandle, SignalingEvent,
};
use tokio::sync::mpsc;

use crate::config::{load_peer_audio_map, parse_signaling_url, save_peer_audio_map};
use crate::diagnostics::DiagnosticsLog;
use crate::peer_audio::{
    clamp_volume, resolve_peer_audio_setting, set_peer_volume, toggle_peer_mute,
    upsert_saved_peer_audio_setting, PeerAudioSetting, PeerAudioSettingsMap,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting { attempt: u32, delay_ms: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeerRtcState {
    #[default]
    Connecting,
    Connected,
    Failed,
}

#[derive(Debug, Clone)]
pub struct SharedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub revision: u64,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RemotePeerView {
    pub peer_id: String,
    pub display_name: String,
    pub is_streaming: bool,
    pub hidden: bool,
    pub muted: bool,
    pub volume: f32,
    pub rtc_state: PeerRtcState,
    pub stats: InboundVideoStats,
    pub frame_slot: Arc<Mutex<Option<SharedVideoFrame>>>,
}

#[derive(Debug, Clone)]
pub struct SessionSnapshot {
    pub connection: ConnectionStatus,
    pub room_code: Option<String>,
    pub local_peer_id: Option<String>,
    pub display_name: String,
    pub peers: Vec<RemotePeerView>,
    pub is_streaming: bool,
    pub quality: QualityPreset,
    pub status_error: Option<String>,
    pub local_preview_slot: Arc<Mutex<Option<SharedVideoFrame>>>,
    pub diagnostics: DiagnosticsLog,
}

impl Default for SessionSnapshot {
    fn default() -> Self {
        Self {
            connection: ConnectionStatus::Disconnected,
            room_code: None,
            local_peer_id: None,
            display_name: String::new(),
            peers: Vec::new(),
            is_streaming: false,
            quality: QualityPreset::P720F30,
            status_error: None,
            local_preview_slot: Arc::new(Mutex::new(None)),
            diagnostics: DiagnosticsLog::default(),
        }
    }
}

pub enum SessionCommand {
    JoinOrCreate {
        signaling_url: String,
        room_code: Option<String>,
        display_name: String,
        password: Option<String>,
    },
    LeaveRoom,
    StartStream {
        source_id: String,
        quality: QualityPreset,
        audio_mode: AudioCaptureMode,
    },
    StopStream,
    SetQuality(QualityPreset),
    SetPeerHidden {
        peer_id: String,
        hidden: bool,
    },
    SetPeerAudio {
        peer_id: String,
        muted: bool,
        volume: f32,
    },
    /// Aplica volume/mute no player e no snapshot durante o drag do slider,
    /// sem persistir no mapa salvo nem no override da sessão.
    SetPeerAudioPreview {
        peer_id: String,
        muted: bool,
        volume: f32,
    },
    Shutdown,
}

enum InternalMediaMsg {
    Video(Arc<EncodedVideoFrame>),
    Audio(Arc<EncodedAudioFrame>),
    StreamStopped(Option<String>),
    Error(String),
}

pub struct SessionController {
    cmd_tx: mpsc::UnboundedSender<SessionCommand>,
    snapshot: Arc<Mutex<SessionSnapshot>>,
    _worker: Option<thread::JoinHandle<()>>,
}

impl SessionController {
    pub fn new(egui_ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let snapshot = Arc::new(Mutex::new(SessionSnapshot::default()));
        let snap_clone = Arc::clone(&snapshot);

        let handle = thread::Builder::new()
            .name("salinha-session".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("create tokio runtime");
                rt.block_on(run_session_loop(cmd_rx, snap_clone, egui_ctx));
            })
            .expect("spawn session thread");

        Self {
            cmd_tx,
            snapshot,
            _worker: Some(handle),
        }
    }

    pub fn send(&self, cmd: SessionCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn command_sender(&self) -> mpsc::UnboundedSender<SessionCommand> {
        self.cmd_tx.clone()
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        self.snapshot.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for SessionController {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(SessionCommand::Shutdown);
        if let Some(handle) = self._worker.take() {
            let _ = handle.join();
        }
    }
}

struct ActiveRoomJoin {
    room_code: Option<String>,
    display_name: String,
    password: Option<String>,
}

struct PeerDecodeWorker {
    tx: Option<std_mpsc::SyncSender<EncodedVideoFrame>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl PeerDecodeWorker {
    fn spawn(
        peer_id: String,
        frame_slot: Arc<Mutex<Option<SharedVideoFrame>>>,
        snapshot: Arc<Mutex<SessionSnapshot>>,
        egui_ctx: egui::Context,
    ) -> Self {
        let (tx, rx) = std_mpsc::sync_channel::<EncodedVideoFrame>(8);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);

        let thread_name = format!("salinha-dec-{}", &peer_id[..peer_id.len().min(8)]);
        let handle = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let Ok(mut decoder) = H264Decoder::new() else {
                    return;
                };
                let mut rgba_buf = Vec::new();
                let mut revision = 0_u64;
                let mut last_dims = (0_u32, 0_u32);

                while let Ok(mut frame) = rx.recv() {
                    if stop_clone.load(Ordering::Relaxed) {
                        break;
                    }
                    // Only jump ahead in the queue if a newer keyframe is already waiting,
                    // so inter-frame P-frame references stay intact.
                    while let Ok(newer) = rx.try_recv() {
                        if newer.is_keyframe {
                            frame = newer;
                        } else if frame.is_keyframe {
                            // Keep keyframe first, decode this P-frame right after by decoding frame first
                            if let Ok(Some((w, h))) =
                                decoder.decode_into(&frame.data, &mut rgba_buf)
                            {
                                revision += 1;
                                rgba_buf = swap_shared_frame(&frame_slot, w, h, revision, rgba_buf);
                                if last_dims != (w, h) {
                                    last_dims = (w, h);
                                    update_peer_dims(&snapshot, &peer_id, w, h);
                                }
                            }
                            frame = newer;
                        } else {
                            // Decode intermediate P-frame in sequence before `newer`
                            let _ = decoder.decode_into(&frame.data, &mut rgba_buf);
                            frame = newer;
                        }
                    }

                    if stop_clone.load(Ordering::Relaxed) {
                        break;
                    }

                    if let Ok(Some((w, h))) = decoder.decode_into(&frame.data, &mut rgba_buf) {
                        revision += 1;
                        rgba_buf = swap_shared_frame(&frame_slot, w, h, revision, rgba_buf);
                        if last_dims != (w, h) {
                            last_dims = (w, h);
                            update_peer_dims(&snapshot, &peer_id, w, h);
                        }
                        egui_ctx.request_repaint();
                    }
                }
            })
            .expect("spawn peer decode thread");

        Self {
            tx: Some(tx),
            stop,
            handle: Some(handle),
        }
    }

    fn push(&self, frame: EncodedVideoFrame) {
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.try_send(frame);
        }
    }
}

impl Drop for PeerDecodeWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn swap_shared_frame(
    slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
    width: u32,
    height: u32,
    revision: u64,
    rgba: Vec<u8>,
) -> Vec<u8> {
    let mut recycled = Vec::new();
    if let Ok(mut guard) = slot.lock() {
        if let Some(prev) = guard.take() {
            recycled = prev.rgba;
        }
        *guard = Some(SharedVideoFrame {
            width,
            height,
            revision,
            rgba,
        });
    }
    recycled
}

fn update_peer_dims(snapshot: &Arc<Mutex<SessionSnapshot>>, peer_id: &str, w: u32, h: u32) {
    if let Ok(mut s) = snapshot.lock() {
        if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
            p.stats.width = w;
            p.stats.height = h;
        }
    }
}

struct ActiveStreamWorker {
    stop_flag: Arc<AtomicBool>,
    force_keyframe: Arc<AtomicBool>,
    target_bitrate: Arc<std::sync::atomic::AtomicU32>,
    _capture_thread: Option<thread::JoinHandle<()>>,
}

impl ActiveStreamWorker {
    fn stop(mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self._capture_thread.take() {
            let _ = handle.join();
        }
    }
}

async fn run_session_loop(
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

    let audio_player = AudioPlayer::new().ok();
    let mut decode_workers: HashMap<String, PeerDecodeWorker> = HashMap::new();
    let mut audio_decoders: HashMap<String, OpusAudioDecoder> = HashMap::new();
    let mut hidden_peers: HashSet<String> = HashSet::new();
    let mut peer_frames: HashMap<String, Arc<Mutex<Option<SharedVideoFrame>>>> = HashMap::new();
    // Override de áudio da sessão atual (por peer_id). Precedência sobre o mapa
    // salvo por nome; peers novos sempre começam mutados (paridade Electron).
    let mut session_audio: HashMap<String, PeerAudioSetting> = HashMap::new();
    let mut saved_audio: PeerAudioSettingsMap = load_peer_audio_map();

    let local_preview_slot = {
        let guard = snapshot.lock().unwrap();
        Arc::clone(&guard.local_preview_slot)
    };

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
                            s.diagnostics
                                .push(format!("Conectando em {signaling_host}"));
                        }
                        egui_ctx.request_repaint();

                        let (handle, rx) = SignalingClient::connect(SignalingClientConfig::new(signaling_url));
                        sig_handle = Some(handle);
                        sig_rx = Some(rx);
                    }
                    Some(SessionCommand::LeaveRoom) => {
                        if let Some(worker) = stream_worker.take() {
                            worker.stop();
                        }
                        if let Some(handle) = sig_handle.take() {
                            let _ = handle.send(ClientMessage::LeaveRoom);
                            handle.disconnect();
                        }
                        sig_rx = None;
                        if let Some(mut mgr) = rtc_mgr.take() {
                            mgr.close_all();
                        }
                        rtc_rx = None;
                        active_join = None;
                        decode_workers.clear();
                        audio_decoders.clear();
                        hidden_peers.clear();
                        peer_frames.clear();
                        session_audio.clear();
                        if let Ok(mut preview) = local_preview_slot.lock() {
                            *preview = None;
                        }
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.connection = ConnectionStatus::Disconnected;
                            s.room_code = None;
                            s.local_peer_id = None;
                            s.peers.clear();
                            s.is_streaming = false;
                            s.status_error = None;
                            s.diagnostics.push("Saiu da sala");
                        }
                        egui_ctx.request_repaint();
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
                        let encoding = compute_outbound_video_encoding(quality, peer_count);
                        let stop_flag = Arc::new(AtomicBool::new(false));
                        let force_keyframe = Arc::new(AtomicBool::new(true));
                        let target_bitrate = Arc::new(std::sync::atomic::AtomicU32::new(encoding.max_bitrate));

                        let worker = spawn_media_capture_worker(
                            source_id.clone(),
                            quality,
                            audio_mode,
                            Arc::clone(&stop_flag),
                            Arc::clone(&force_keyframe),
                            Arc::clone(&target_bitrate),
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
                            s.diagnostics.push(format!(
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
                            let enc = compute_outbound_video_encoding(q, peer_count);
                            worker.target_bitrate.store(enc.max_bitrate, Ordering::Relaxed);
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
                            s.diagnostics.push("WebSocket conectado à sinalização");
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
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.connection = ConnectionStatus::Reconnecting { attempt, delay_ms };
                            s.diagnostics.push(format!("Reconectando (#{attempt}) em {delay_ms}ms"));
                        }
                        egui_ctx.request_repaint();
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
                            s.diagnostics.push(format!("Erro de sinalização: {err}"));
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
                                    s.diagnostics.push(format!("Sala criada: {room_code}"));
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
                                    s.diagnostics.push(format!("Entrou na sala {room_code}"));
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
                                    s.diagnostics.push(format!("Participante entrou: {}", peer.display_name));
                                }
                                if let Some(worker) = stream_worker.as_ref() {
                                    let peer_count = snapshot.lock().unwrap().peers.len().max(1);
                                    let enc = compute_outbound_video_encoding(current_quality, peer_count);
                                    worker.target_bitrate.store(enc.max_bitrate, Ordering::Relaxed);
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
                                    s.diagnostics.push(format!("Participante saiu: {peer_id}"));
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
                                let mut s = snapshot.lock().unwrap();
                                s.status_error = Some(message.clone());
                                s.diagnostics.push(format!("Erro [{code}]: {message}"));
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
                        s.diagnostics.push(format!(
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
                        s.diagnostics.push(format!(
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
                        s.diagnostics.push(format!(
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
                    }
                    None => {
                        rtc_rx = None;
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
                        s.diagnostics.push(format!("Erro de mídia: {msg}"));
                    }
                    Some(InternalMediaMsg::StreamStopped(err_msg)) => {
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
                            s.diagnostics.push(format!("Captura encerrada: {msg}"));
                        }
                    }
                    None => {}
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_peer_audio(
    snapshot: &Arc<Mutex<SessionSnapshot>>,
    audio_player: Option<&AudioPlayer>,
    session_audio: &mut HashMap<String, PeerAudioSetting>,
    saved_audio: &mut PeerAudioSettingsMap,
    peer_id: &str,
    muted: bool,
    volume: f32,
    persist: bool,
    egui_ctx: &egui::Context,
) {
    // Estado autoritativo: resolve o atual e distingue a intenção.
    // Volume diferente do atual = movimento do slider (volume > 0 desmuta);
    // volume igual = botão de mute (aplica regra 0 -> 50% ao desmutar).
    let display_name = snapshot
        .lock()
        .ok()
        .and_then(|s| {
            s.peers
                .iter()
                .find(|p| p.peer_id == peer_id)
                .map(|p| p.display_name.clone())
        })
        .unwrap_or_default();
    let current = resolve_peer_audio_setting(session_audio, saved_audio, peer_id, &display_name);
    let next = if (clamp_volume(volume) - current.volume).abs() > f32::EPSILON {
        set_peer_volume(current, volume)
    } else if muted == current.muted {
        current
    } else {
        // Botão de mute: equivale ao toggle (inclui regra 0 -> 50%).
        toggle_peer_mute(current)
    };
    if persist && (next != current || !session_audio.contains_key(peer_id)) {
        session_audio.insert(peer_id.to_owned(), next);
        if !display_name.is_empty() {
            upsert_saved_peer_audio_setting(saved_audio, &display_name, next);
            save_peer_audio_map(saved_audio);
        }
    }
    if let Some(player) = audio_player {
        player.set_peer_muted(peer_id, next.muted);
        player.set_peer_volume(peer_id, next.volume);
    }
    if let Ok(mut s) = snapshot.lock() {
        if let Some(p) = s.peers.iter_mut().find(|p| p.peer_id == peer_id) {
            p.muted = next.muted;
            p.volume = next.volume;
        }
    }
    egui_ctx.request_repaint();
}

fn stop_local_stream(
    stream_worker: &mut Option<ActiveStreamWorker>,
    rtc_mgr: &mut Option<RoomRtcManager>,
    sig_handle: Option<&SignalingClientHandle>,
    local_preview_slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
    snapshot: &Arc<Mutex<SessionSnapshot>>,
    egui_ctx: &egui::Context,
) {
    if let Some(worker) = stream_worker.take() {
        worker.stop();
    }
    if let Some(mgr) = rtc_mgr.as_mut() {
        mgr.set_streaming(false);
    }
    if let Some(handle) = sig_handle {
        let _ = handle.send(ClientMessage::StreamState {
            is_streaming: false,
        });
    }
    if let Ok(mut preview) = local_preview_slot.lock() {
        *preview = None;
    }
    if let Ok(mut s) = snapshot.lock() {
        s.is_streaming = false;
        s.diagnostics.push("Transmissão encerrada");
    }
    egui_ctx.request_repaint();
}

#[allow(clippy::too_many_arguments)]
fn spawn_media_capture_worker(
    source_id: String,
    quality: QualityPreset,
    audio_mode: AudioCaptureMode,
    stop_flag: Arc<AtomicBool>,
    force_keyframe: Arc<AtomicBool>,
    target_bitrate: Arc<std::sync::atomic::AtomicU32>,
    local_preview_slot: Arc<Mutex<Option<SharedVideoFrame>>>,
    media_tx: mpsc::Sender<InternalMediaMsg>,
    egui_ctx: egui::Context,
) -> ActiveStreamWorker {
    let stop_clone = Arc::clone(&stop_flag);
    let fk_clone = Arc::clone(&force_keyframe);
    let bitrate_clone = Arc::clone(&target_bitrate);

    let capture_thread = thread::Builder::new()
        .name("salinha-capture-encode".into())
        .spawn(move || {
            let (raw_tx, raw_rx) = std_mpsc::sync_channel::<RawRgbaFrame>(2);
            let mut capture: CaptureHandle =
                match start_screen_capture(&source_id, quality.fps(), raw_tx) {
                    Ok(h) => h,
                    Err(err) => {
                        let _ = media_tx
                            .blocking_send(InternalMediaMsg::StreamStopped(Some(err.to_string())));
                        return;
                    }
                };

            let initial_bps = bitrate_clone.load(Ordering::Relaxed);
            let mut h264 = match H264Encoder::new(initial_bps, quality.fps()) {
                Ok(enc) => enc,
                Err(err) => {
                    capture.stop();
                    let _ = media_tx
                        .blocking_send(InternalMediaMsg::StreamStopped(Some(err.to_string())));
                    return;
                }
            };

            // Optional system or per-app audio loopback thread
            let audio_thread = if audio_mode != AudioCaptureMode::None {
                let stop_audio = Arc::clone(&stop_clone);
                let audio_tx = media_tx.clone();
                Some(
                    thread::Builder::new()
                        .name("salinha-audio-encode".into())
                        .spawn(move || {
                            let (pcm_tx, pcm_rx) = std_mpsc::sync_channel::<Vec<f32>>(16);
                            let _audio_cap = match AudioCapture::start(audio_mode, pcm_tx) {
                                Ok(cap) => cap,
                                Err(err) => {
                                    tracing::warn!(
                                        "Falha ao iniciar captura de áudio ({audio_mode:?}): {err}"
                                    );
                                    let _ = audio_tx.try_send(InternalMediaMsg::Error(format!(
                                        "Falha ao iniciar a captura de áudio: {err}"
                                    )));
                                    return;
                                }
                            };
                            let Ok(mut opus) = OpusAudioEncoder::new() else {
                                return;
                            };
                            let started = Instant::now();
                            while !stop_audio.load(Ordering::Relaxed) {
                                match pcm_rx.recv_timeout(Duration::from_millis(50)) {
                                    Ok(pcm) => {
                                        if let Ok(pkt) = opus.encode_frame(&pcm) {
                                            let frame = Arc::new(EncodedAudioFrame {
                                                timestamp_us: started.elapsed().as_micros() as u64,
                                                data: Arc::from(pkt),
                                            });
                                            let _ =
                                                audio_tx.try_send(InternalMediaMsg::Audio(frame));
                                        }
                                    }
                                    Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
                                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                                }
                            }
                        })
                        .expect("spawn audio encode thread"),
                )
            } else {
                None
            };

            let (max_w, max_h) = quality.dimensions();
            let mut i420 = I420Buffer::default();
            let mut preview_rev = 0_u64;
            let mut last_preview_at = Instant::now();

            while !stop_clone.load(Ordering::Relaxed) {
                if capture.is_capture_closed() {
                    break;
                }
                match raw_rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(mut frame) => {
                        // Drain to newest frame if a second frame queued up while encoding.
                        while let Ok(newer) = raw_rx.try_recv() {
                            frame = newer;
                        }

                        let (dst_w, dst_h) =
                            fit_even_dimensions(frame.width, frame.height, max_w, max_h);
                        if rgba_to_i420_scaled(
                            &frame.data,
                            frame.width,
                            frame.height,
                            dst_w,
                            dst_h,
                            &mut i420,
                        )
                        .is_err()
                        {
                            continue;
                        }

                        let desired_bps = bitrate_clone.load(Ordering::Relaxed);
                        let _ = h264.set_target_bitrate(desired_bps);

                        if fk_clone.swap(false, Ordering::Relaxed) {
                            h264.force_keyframe();
                        }

                        if let Ok(Some(encoded)) =
                            h264.encode_i420(&i420, frame.timestamp_us / 1000)
                        {
                            let packet = Arc::new(EncodedVideoFrame {
                                timestamp_us: frame.timestamp_us,
                                is_keyframe: encoded.is_keyframe,
                                data: Arc::from(encoded.data),
                            });
                            let _ = media_tx.try_send(InternalMediaMsg::Video(packet));
                        }

                        // Update local preview at <= 30fps to save UI upload bandwidth.
                        if last_preview_at.elapsed() >= Duration::from_millis(33) {
                            last_preview_at = Instant::now();
                            preview_rev += 1;
                            if let Ok(mut slot) = local_preview_slot.lock() {
                                *slot = Some(SharedVideoFrame {
                                    width: frame.width,
                                    height: frame.height,
                                    revision: preview_rev,
                                    rgba: frame.data,
                                });
                            }
                            egui_ctx.request_repaint();
                        }
                    }
                    Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }

            capture.stop();
            if !stop_clone.load(Ordering::SeqCst) {
                // Envia antes do join do áudio (a sessão libera a thread de
                // áudio ao processar este aviso); tenta de novo se o canal
                // estiver cheio, abandonando se a sessão já pediu a parada.
                let mut msg = InternalMediaMsg::StreamStopped(Some(
                    "A janela ou tela compartilhada foi fechada.".to_owned(),
                ));
                loop {
                    match media_tx.try_send(msg) {
                        Ok(()) => break,
                        Err(mpsc::error::TrySendError::Full(returned)) => {
                            if stop_clone.load(Ordering::SeqCst) {
                                break;
                            }
                            msg = returned;
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
            }
            if let Some(at) = audio_thread {
                let _ = at.join();
            }
        })
        .expect("spawn capture encode thread");

    ActiveStreamWorker {
        stop_flag,
        force_keyframe,
        target_bitrate,
        _capture_thread: Some(capture_thread),
    }
}
