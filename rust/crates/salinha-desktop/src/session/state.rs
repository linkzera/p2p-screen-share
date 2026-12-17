use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32};
use salinha_media::{AudioCaptureMode, AudioPlayer};
use salinha_rtc::{EncodedAudioFrame, EncodedVideoFrame, InboundVideoStats, QualityPreset};

use crate::config::save_peer_audio_map;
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

/// Ritmo do preview local produzido pela thread de captura: nenhum quadro.
/// A UI publica o modo a cada frame conforme foco/visibilidade da janela —
/// enquanto o jogo está em primeiro plano, preview em tela cheia atrás dele
/// era CPU e upload de textura jogados fora.
pub(crate) const PREVIEW_MODE_OFF: u32 = 0;
/// Janela desfocada mas visível (ex.: segundo monitor): preview reduzido.
pub(crate) const PREVIEW_MODE_LOW: u32 = 1;
/// Janela em foco e visível: preview em tempo real, como antes.
pub(crate) const PREVIEW_MODE_FULL: u32 = 2;

/// Intervalo mínimo entre quadros do preview local para cada modo;
/// `None` desliga a produção de preview.
pub(crate) fn preview_interval_for_mode(mode: u32) -> Option<Duration> {
    match mode {
        PREVIEW_MODE_FULL => Some(Duration::from_millis(33)),
        PREVIEW_MODE_LOW => Some(Duration::from_millis(200)),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct SharedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub revision: u64,
    /// Pixels já no formato da textura egui; preenchidos na thread de decode/preview.
    pub pixels: Vec<Color32>,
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
    pub diagnostics: Arc<Mutex<DiagnosticsLog>>,
}

impl SessionSnapshot {
    pub fn push_diag(&self, msg: impl AsRef<str>) {
        if let Ok(mut d) = self.diagnostics.lock() {
            d.push(msg);
        }
    }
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
            diagnostics: Arc::new(Mutex::new(DiagnosticsLog::default())),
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

pub(super) enum InternalMediaMsg {
    Video(Arc<EncodedVideoFrame>),
    Audio(Arc<EncodedAudioFrame>),
    StreamStopped(Option<String>),
    Error(String),
}

pub(super) struct ActiveRoomJoin {
    pub(super) room_code: Option<String>,
    pub(super) display_name: String,
    pub(super) password: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_peer_audio(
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
