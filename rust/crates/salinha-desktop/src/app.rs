use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Margin, RichText, Shadow, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use salinha_media::{
    list_audio_apps, list_video_sources, spawn_thumbnail_workers, supports_app_audio_isolation,
    AppAudioSource, AudioCaptureMode, SourceKind, SourceThumbnail, VideoSource,
};
use salinha_protocol::{
    is_valid_room_code, normalize_room_code, MAX_ROOM_PASSWORD_LENGTH, MIN_ROOM_PASSWORD_LENGTH,
};
use salinha_rtc::{compute_outbound_video_encoding, InboundVideoStats, QualityPreset};

use crate::config::{
    add_to_history, is_local_ws_host, load_prefs, parse_signaling_url, resolve_retransmit_source,
    save_prefs, LastCapture, UserPrefs, MAX_ROOM_HISTORY, MAX_SIGNALING_HISTORY,
};
use crate::session::{
    ConnectionStatus, PeerRtcState, RemotePeerView, SessionCommand, SessionController,
    SessionSnapshot, SharedVideoFrame,
};
use crate::theme::{
    self, ACCENT, ACCENT_BG, ACCENT_TEXT, BG_PRIMARY, BG_SECONDARY, BG_TERTIARY, BG_VIDEO, BORDER,
    DANGER, DANGER_BG, DANGER_TEXT, SUCCESS, SUCCESS_BG, SUCCESS_TEXT, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY, WARNING_BG, WARNING_TEXT,
};
use crate::update::{self, UpdateNotice};

const TOAST_DURATION: Duration = Duration::from_secs(3);

struct ToastMessage {
    text: String,
    expires_at: Instant,
}

struct TextureSlot {
    revision: u64,
    handle: TextureHandle,
}

enum UpdateInstallUiStatus {
    Scheduled(String),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
enum PickerIntent {
    ChangeStream,
    CreateAndStream,
    JoinAndStream,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerTab {
    Monitors,
    Windows,
}

impl PickerTab {
    fn kind(self) -> SourceKind {
        match self {
            PickerTab::Monitors => SourceKind::Monitor,
            PickerTab::Windows => SourceKind::Window,
        }
    }

    fn from_kind(kind: SourceKind) -> Self {
        match kind {
            SourceKind::Monitor => PickerTab::Monitors,
            SourceKind::Window => PickerTab::Windows,
        }
    }
}

struct PendingAutoStream {
    source_id: String,
    quality: QualityPreset,
    audio_mode: AudioCaptureMode,
}

pub struct SalinhaApp {
    prefs: UserPrefs,
    room_input: String,
    password_input: String,
    sources: Vec<VideoSource>,
    selected_source_id: String,
    audio_apps: Vec<AppAudioSource>,
    selected_audio_pid: Option<u32>,
    audio_mode: AudioCaptureMode,
    audio_mode_touched: bool,
    show_local_preview: bool,
    focused_peer_id: Option<String>,
    pip_peer_id: Option<String>,
    pip_was_open: bool,
    window_fullscreen: bool,
    toast: Option<ToastMessage>,
    update_notice_rx: mpsc::Receiver<Option<UpdateNotice>>,
    update_install_rx: mpsc::Receiver<Result<String, String>>,
    update_install_tx: mpsc::Sender<Result<String, String>>,
    update_check_rx: mpsc::Receiver<Result<Option<UpdateNotice>, String>>,
    update_check_tx: mpsc::Sender<Result<Option<UpdateNotice>, String>>,
    update_checking: bool,
    update_progress_rx: mpsc::Receiver<u8>,
    update_progress_tx: mpsc::Sender<u8>,
    update_progress: Option<u8>,
    update_notice: Option<UpdateNotice>,
    update_install_status: Option<UpdateInstallUiStatus>,
    update_installing: bool,
    dismissed_update_version: Option<String>,
    session: SessionController,
    textures: HashMap<String, TextureSlot>,
    show_picker: bool,
    picker_intent: PickerIntent,
    picker_tab: PickerTab,
    picker_query: String,
    picker_selected_id: Option<String>,
    picker_audio_mode: AudioCaptureMode,
    picker_audio_touched: bool,
    picker_app_pid: Option<u32>,
    picker_quality: QualityPreset,
    picker_cols: usize,
    thumbs: HashMap<String, TextureHandle>,
    thumb_rx: Option<mpsc::Receiver<SourceThumbnail>>,
    pending_auto_stream: Option<PendingAutoStream>,
    show_lobby_server: bool,
    lobby_focus_target: Option<&'static str>,
}

impl SalinhaApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply_salinha_theme(&cc.egui_ctx);

        let prefs = load_prefs();
        let sources = list_video_sources().unwrap_or_default();
        let selected_source_id = sources.first().map(|s| s.id.clone()).unwrap_or_default();
        let audio_apps = if supports_app_audio_isolation() {
            list_audio_apps()
        } else {
            Vec::new()
        };
        let matched_audio_pid = find_matching_audio_pid(&selected_source_id, &audio_apps);
        let audio_mode = prefs
            .audio_mode
            .filter(|mode| !matches!(mode, AudioCaptureMode::App(0)))
            .unwrap_or(match matched_audio_pid {
                Some(pid) => AudioCaptureMode::App(pid),
                None => AudioCaptureMode::System,
            });
        let selected_audio_pid = match audio_mode {
            AudioCaptureMode::App(pid) => Some(pid),
            _ => matched_audio_pid,
        };
        let audio_mode_touched = prefs.audio_mode.is_some();
        let picker_quality = prefs.quality;

        let room_input = prefs.last_room_code.clone();
        let session = SessionController::new(cc.egui_ctx.clone());
        let (update_tx, update_notice_rx) = mpsc::channel();
        let (update_install_tx, update_install_rx) = mpsc::channel();
        let (update_check_tx, update_check_rx) = mpsc::channel();
        let (update_progress_tx, update_progress_rx) = mpsc::channel();
        let update_ctx = cc.egui_ctx.clone();
        let _ = thread::Builder::new()
            .name("update-check".to_owned())
            .spawn(move || loop {
                if update_tx.send(update::check_for_update()).is_err() {
                    break;
                }
                update_ctx.request_repaint();
                thread::sleep(update::CHECK_INTERVAL);
            });

        Self {
            prefs,
            room_input,
            password_input: String::new(),
            sources,
            selected_source_id,
            audio_apps,
            selected_audio_pid,
            audio_mode,
            audio_mode_touched,
            show_local_preview: true,
            focused_peer_id: None,
            pip_peer_id: None,
            pip_was_open: false,
            window_fullscreen: false,
            toast: None,
            update_notice_rx,
            update_install_rx,
            update_install_tx,
            update_check_rx,
            update_check_tx,
            update_checking: false,
            update_progress_rx,
            update_progress_tx,
            update_progress: None,
            update_notice: None,
            update_install_status: None,
            update_installing: false,
            dismissed_update_version: None,
            session,
            textures: HashMap::new(),
            show_picker: false,
            picker_intent: PickerIntent::ChangeStream,
            picker_tab: PickerTab::Monitors,
            picker_query: String::new(),
            picker_selected_id: None,
            picker_audio_mode: audio_mode,
            picker_audio_touched: false,
            picker_app_pid: selected_audio_pid,
            picker_quality,
            picker_cols: 3,
            thumbs: HashMap::new(),
            thumb_rx: None,
            pending_auto_stream: None,
            show_lobby_server: false,
            lobby_focus_target: None,
        }
    }

    fn sync_audio_to_selected_source(&mut self) {
        if !self.audio_mode_touched && supports_app_audio_isolation() {
            if let Some(pid) = find_matching_audio_pid(&self.selected_source_id, &self.audio_apps) {
                self.selected_audio_pid = Some(pid);
                self.audio_mode = AudioCaptureMode::App(pid);
            } else if self
                .sources
                .iter()
                .find(|s| s.id == self.selected_source_id)
                .is_some_and(|s| s.kind == SourceKind::Monitor)
            {
                self.audio_mode = AudioCaptureMode::System;
            }
        }
    }

    fn refresh_sources(&mut self) {
        self.sources = list_video_sources().unwrap_or_default();
        if !self.sources.iter().any(|s| s.id == self.selected_source_id) {
            self.selected_source_id = self
                .sources
                .first()
                .map(|s| s.id.clone())
                .unwrap_or_default();
        }
        self.audio_apps = if supports_app_audio_isolation() {
            list_audio_apps()
        } else {
            Vec::new()
        };
        let selected_vanished = self
            .selected_audio_pid
            .is_some_and(|pid| !self.audio_apps.iter().any(|a| a.pid == pid));
        if selected_vanished {
            self.selected_audio_pid = None;
            if matches!(self.audio_mode, AudioCaptureMode::App(_)) {
                let fallback_pid =
                    find_matching_audio_pid(&self.selected_source_id, &self.audio_apps)
                        .or_else(|| self.audio_apps.first().map(|a| a.pid));
                self.selected_audio_pid = fallback_pid;
                self.audio_mode = AudioCaptureMode::App(fallback_pid.unwrap_or(0));
            }
        }
        self.sync_audio_to_selected_source();
    }

    fn persist_prefs(&self) {
        let mut prefs = self.prefs.clone();
        prefs.last_room_code = self.room_input.trim().to_ascii_uppercase();
        save_prefs(&prefs);
    }

    fn sync_picker_audio_to_selected_source(&mut self) {
        if self.picker_audio_touched || !supports_app_audio_isolation() {
            return;
        }
        let Some(selected_id) = self.picker_selected_id.clone() else {
            return;
        };
        if let Some(pid) = find_matching_audio_pid(&selected_id, &self.audio_apps) {
            self.picker_app_pid = Some(pid);
            self.picker_audio_mode = AudioCaptureMode::App(pid);
        } else if self
            .sources
            .iter()
            .find(|s| s.id == selected_id)
            .is_some_and(|s| s.kind == SourceKind::Monitor)
        {
            self.picker_audio_mode = AudioCaptureMode::System;
        }
    }

    fn spawn_picker_thumbs(&mut self, tab: PickerTab) {
        let ids: Vec<String> = self
            .sources
            .iter()
            .filter(|s| s.kind == tab.kind())
            .map(|s| s.id.clone())
            .collect();
        self.thumb_rx = Some(spawn_thumbnail_workers(
            ids,
            192,
            108,
            Duration::from_millis(400),
            6,
        ));
    }

    fn open_picker(&mut self, intent: PickerIntent) {
        self.refresh_sources();
        self.picker_intent = intent;
        self.show_picker = true;
        self.picker_query.clear();
        self.picker_tab = self
            .sources
            .iter()
            .find(|s| s.id == self.selected_source_id)
            .map(|s| PickerTab::from_kind(s.kind))
            .unwrap_or(
                if self.sources.iter().any(|s| s.kind == SourceKind::Monitor) {
                    PickerTab::Monitors
                } else {
                    PickerTab::Windows
                },
            );
        self.picker_selected_id = if self.sources.iter().any(|s| s.id == self.selected_source_id) {
            Some(self.selected_source_id.clone())
        } else {
            self.sources
                .iter()
                .find(|s| s.kind == self.picker_tab.kind())
                .map(|s| s.id.clone())
        };
        self.picker_audio_mode = self.audio_mode;
        self.picker_audio_touched = self.audio_mode_touched;
        self.picker_app_pid = self.selected_audio_pid.or_else(|| {
            self.picker_selected_id
                .as_deref()
                .and_then(|id| find_matching_audio_pid(id, &self.audio_apps))
        });
        self.picker_quality = self.prefs.quality;
        self.thumbs.clear();
        self.sync_picker_audio_to_selected_source();
        self.spawn_picker_thumbs(self.picker_tab);
    }

    fn close_picker(&mut self) {
        self.show_picker = false;
        self.thumb_rx = None;
    }

    fn record_entry_histories(&mut self, join_room_code: Option<&str>) {
        let signaling_url = self.prefs.signaling_url.trim().to_owned();
        add_to_history(
            &mut self.prefs.signaling_history,
            &signaling_url,
            MAX_SIGNALING_HISTORY,
        );
        if let Some(room_code) = join_room_code {
            let normalized = normalize_room_code(room_code);
            if !normalized.is_empty() {
                add_to_history(&mut self.prefs.room_history, &normalized, MAX_ROOM_HISTORY);
            }
        }
    }

    fn remember_capture(
        &mut self,
        source_id: &str,
        quality: QualityPreset,
        audio_mode: AudioCaptureMode,
    ) {
        if let Some(source) = self.sources.iter().find(|s| s.id == source_id).cloned() {
            self.prefs.last_capture = Some(LastCapture::new(&source, quality, audio_mode));
            self.prefs.audio_mode = Some(audio_mode);
            self.prefs.quality = quality;
        }
    }

    fn effective_picker_audio_mode(&self) -> AudioCaptureMode {
        match self.picker_audio_mode {
            AudioCaptureMode::App(0) => match self.picker_app_pid.filter(|pid| *pid != 0) {
                Some(pid) => AudioCaptureMode::App(pid),
                None => AudioCaptureMode::App(0),
            },
            mode => mode,
        }
    }

    fn picker_filtered_sources(&self) -> Vec<VideoSource> {
        let query = normalize_search_text(&self.picker_query);
        self.sources
            .iter()
            .filter(|s| s.kind == self.picker_tab.kind())
            .filter(|s| query.is_empty() || normalize_search_text(&s.name).contains(&query))
            .cloned()
            .collect()
    }

    fn picker_block_reason(&self) -> Option<String> {
        let Some(selected_id) = self.picker_selected_id.as_ref() else {
            return Some("Selecione uma fonte para transmitir.".to_owned());
        };
        if !self.sources.iter().any(|s| &s.id == selected_id) {
            return Some("Selecione uma fonte para transmitir.".to_owned());
        }
        match self.effective_picker_audio_mode() {
            AudioCaptureMode::App(0) => {
                Some("Selecione um aplicativo para capturar o áudio.".to_owned())
            }
            AudioCaptureMode::App(pid) => {
                if !supports_app_audio_isolation() {
                    Some(
                        "O áudio isolado por aplicativo não é suportado nesta plataforma."
                            .to_owned(),
                    )
                } else if !self.audio_apps.is_empty()
                    && !self.audio_apps.iter().any(|a| a.pid == pid)
                {
                    Some("O aplicativo de áudio selecionado não está mais disponível.".to_owned())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn confirm_picker(&mut self) {
        let Some(source) = self
            .picker_selected_id
            .as_ref()
            .and_then(|id| self.sources.iter().find(|s| &s.id == id).cloned())
        else {
            return;
        };
        let audio_mode = self.effective_picker_audio_mode();
        if matches!(audio_mode, AudioCaptureMode::App(0)) {
            return;
        }
        let quality = self.picker_quality;
        let intent = self.picker_intent;

        self.selected_source_id = source.id.clone();
        self.audio_mode = audio_mode;
        self.audio_mode_touched = self.picker_audio_touched;
        if let AudioCaptureMode::App(pid) = audio_mode {
            self.selected_audio_pid = Some(pid);
        }
        self.remember_capture(&source.id, quality, audio_mode);
        self.close_picker();

        match intent {
            PickerIntent::ChangeStream => {
                self.persist_prefs();
                self.session.send(SessionCommand::StartStream {
                    source_id: source.id.clone(),
                    quality,
                    audio_mode,
                });
            }
            PickerIntent::CreateAndStream => {
                self.record_entry_histories(None);
                self.persist_prefs();
                self.pending_auto_stream = Some(PendingAutoStream {
                    source_id: source.id.clone(),
                    quality,
                    audio_mode,
                });
                self.session.send(SessionCommand::JoinOrCreate {
                    signaling_url: self.prefs.signaling_url.trim().to_owned(),
                    room_code: None,
                    display_name: self.prefs.display_name.clone(),
                    password: Some(self.password_input.clone()),
                });
            }
            PickerIntent::JoinAndStream => {
                let room_code = self.room_input.clone();
                self.record_entry_histories(Some(&room_code));
                self.persist_prefs();
                self.pending_auto_stream = Some(PendingAutoStream {
                    source_id: source.id.clone(),
                    quality,
                    audio_mode,
                });
                self.session.send(SessionCommand::JoinOrCreate {
                    signaling_url: self.prefs.signaling_url.trim().to_owned(),
                    room_code: Some(room_code),
                    display_name: self.prefs.display_name.clone(),
                    password: Some(self.password_input.clone()),
                });
            }
        }
    }

    fn process_pending_auto_stream(&mut self, snap: &SessionSnapshot) {
        if self.pending_auto_stream.is_none() {
            return;
        }
        // Erro após conectar ou queda terminal: não transmite sozinho depois.
        if snap.status_error.is_some()
            && matches!(
                snap.connection,
                ConnectionStatus::Connected | ConnectionStatus::Disconnected
            )
        {
            self.pending_auto_stream = None;
            return;
        }
        if snap.room_code.is_some()
            && !snap.is_streaming
            && matches!(snap.connection, ConnectionStatus::Connected)
        {
            let pending = self.pending_auto_stream.take().expect("pending presente");
            self.session.send(SessionCommand::StartStream {
                source_id: pending.source_id,
                quality: pending.quality,
                audio_mode: pending.audio_mode,
            });
        }
    }

    fn poll_picker_thumbs(&mut self, ctx: &egui::Context) {
        if !self.show_picker {
            return;
        }
        let mut received = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = self.thumb_rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(thumb) => received.push(thumb),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for thumb in received {
            let expected = (thumb.width as usize)
                .saturating_mul(thumb.height as usize)
                .saturating_mul(4);
            if thumb.width == 0 || thumb.height == 0 || thumb.rgba.len() < expected {
                continue;
            }
            let image = ColorImage::from_rgba_unmultiplied(
                [thumb.width as usize, thumb.height as usize],
                &thumb.rgba[..expected],
            );
            let handle = ctx.load_texture(
                format!("picker_thumb_{}", thumb.source_id),
                image,
                TextureOptions::LINEAR,
            );
            self.thumbs.insert(thumb.source_id, handle);
        }
        if disconnected {
            self.thumb_rx = None;
        }
        if self.thumb_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
    }

    fn start_manual_update_check(&mut self, ctx: &egui::Context) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        let sender = self.update_check_tx.clone();
        let repaint = ctx.clone();
        let spawned = thread::Builder::new()
            .name("update-check-manual".to_owned())
            .spawn(move || {
                let result = update::check_for_update_detailed();
                let _ = sender.send(result);
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.update_checking = false;
            self.show_toast(
                "Não foi possível iniciar a verificação de atualização.",
                ctx,
            );
        }
    }

    fn show_toast(&mut self, text: impl Into<String>, ctx: &egui::Context) {
        self.toast = Some(ToastMessage {
            text: text.into(),
            expires_at: Instant::now() + TOAST_DURATION,
        });
        ctx.request_repaint_after(TOAST_DURATION);
    }

    fn prune_toast(&mut self, ctx: &egui::Context) {
        if let Some(remaining) = prune_toast_at(&mut self.toast, Instant::now()) {
            ctx.request_repaint_after(remaining);
        }
    }

    fn render_topbar_left(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        // Brand dot + title + version badge
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(11.0), egui::Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 5.0, ACCENT);

        ui.label(
            RichText::new("Salinha P2P")
                .size(16.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        theme::pill_badge(
            ui,
            concat!("v", env!("CARGO_PKG_VERSION")),
            BG_TERTIARY,
            BORDER,
            TEXT_MUTED,
        );

        if let Some(code) = snap.room_code.as_deref() {
            ui.add_space(6.0);
            theme::pill_badge(ui, &format!("Sala {code}"), ACCENT_BG, ACCENT, ACCENT_TEXT);
            if ui.add(theme::secondary_button("Copiar")).clicked() {
                ui.ctx().copy_text(code.to_owned());
                self.show_toast("Código da sala copiado!", ui.ctx());
            }
        }
    }

    fn render_topbar_actions(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot, reverse: bool) {
        #[derive(Clone, Copy)]
        enum Action {
            Status,
            CheckUpdate,
            Live,
            Connecting,
            Hidden,
            Participants,
            Diagnostics,
            Exit,
        }
        // `reverse` is used inside a right-to-left layout on wide windows:
        // the first item added ends up rightmost.
        let order = if reverse {
            [
                Action::Exit,
                Action::Diagnostics,
                Action::Participants,
                Action::Hidden,
                Action::Connecting,
                Action::Live,
                Action::CheckUpdate,
                Action::Status,
            ]
        } else {
            [
                Action::Status,
                Action::CheckUpdate,
                Action::Live,
                Action::Connecting,
                Action::Hidden,
                Action::Participants,
                Action::Diagnostics,
                Action::Exit,
            ]
        };
        let in_room = snap.room_code.is_some();
        for action in order {
            match action {
                Action::Exit => {
                    if in_room && ui.add(theme::danger_button("Sair")).clicked() {
                        self.focused_peer_id = None;
                        self.pip_peer_id = None;
                        self.pip_was_open = false;
                        self.pending_auto_stream = None;
                        self.close_picker();
                        self.exit_fullscreen(ui.ctx());
                        self.toast = None;
                        self.textures.clear();
                        self.session.send(SessionCommand::LeaveRoom);
                    }
                }
                Action::Diagnostics => {
                    if in_room && ui.add(theme::secondary_button("Diagnóstico")).clicked() {
                        let report = snap.diagnostics.format_report(
                            &self.prefs.signaling_url,
                            snap.room_code.as_deref(),
                            snap.local_peer_id.as_deref(),
                            snap.quality,
                            snap.peers.len() + 1,
                        );
                        ui.ctx().copy_text(report);
                        self.show_toast("Diagnóstico copiado!", ui.ctx());
                    }
                }
                Action::Participants => {
                    if in_room {
                        let peer_names: Vec<String> =
                            snap.peers.iter().map(|p| p.display_name.clone()).collect();
                        let participants_tooltip =
                            room_participants_tooltip(&snap.display_name, &peer_names);
                        theme::pill_badge(
                            ui,
                            &format!("{} na sala", snap.peers.len() + 1),
                            BG_TERTIARY,
                            BORDER,
                            TEXT_SECONDARY,
                        )
                        .on_hover_text(participants_tooltip);
                    }
                }
                Action::Hidden => {
                    if in_room {
                        let hidden_count = snap.peers.iter().filter(|p| p.hidden).count();
                        let visible_count = snap.peers.len() - hidden_count;
                        if hidden_count > 0 {
                            theme::pill_badge(
                                ui,
                                &format!("{visible_count} visíveis · {hidden_count} ocultas"),
                                BG_TERTIARY,
                                BORDER,
                                TEXT_SECONDARY,
                            );
                        }
                    }
                }
                Action::Connecting => {
                    if in_room {
                        let connecting_count =
                            snap.peers.iter().filter(|p| !p.is_streaming).count();
                        if connecting_count > 0 {
                            theme::pill_badge(
                                ui,
                                &format!("{connecting_count} conectando"),
                                WARNING_BG,
                                WARNING_TEXT,
                                WARNING_TEXT,
                            );
                        }
                    }
                }
                Action::Live => {
                    if in_room {
                        let live_count = snap.peers.iter().filter(|p| p.is_streaming).count();
                        theme::pill_badge(
                            ui,
                            &format!("{live_count} ao vivo"),
                            SUCCESS_BG,
                            SUCCESS,
                            SUCCESS_TEXT,
                        );
                    }
                }
                Action::CheckUpdate => {
                    let check_label = if self.update_checking {
                        "Verificando…"
                    } else {
                        "Verificar atualização"
                    };
                    if ui
                        .add_enabled(!self.update_checking, theme::secondary_button(check_label))
                        .clicked()
                    {
                        let ctx = ui.ctx().clone();
                        self.start_manual_update_check(&ctx);
                    }
                }
                Action::Status => {
                    let (status_text, bg, border, fg) = match &snap.connection {
                        ConnectionStatus::Connected => {
                            ("Conectado", SUCCESS_BG, SUCCESS, SUCCESS_TEXT)
                        }
                        ConnectionStatus::Connecting => {
                            ("Conectando…", WARNING_BG, WARNING_TEXT, WARNING_TEXT)
                        }
                        ConnectionStatus::Reconnecting { .. } => {
                            ("Reconectando…", WARNING_BG, WARNING_TEXT, WARNING_TEXT)
                        }
                        ConnectionStatus::Disconnected => {
                            ("Desconectado", BG_TERTIARY, BORDER, TEXT_MUTED)
                        }
                    };
                    theme::pill_badge(ui, status_text, bg, border, fg);
                }
            }
        }
    }

    fn render_topbar(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        egui::Panel::top("salinha_topbar")
            .frame(
                egui::Frame::new()
                    .fill(BG_SECONDARY)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                // Right-aligned actions only fit on wide windows; below that
                // they flow inline and wrap instead of colliding with the
                // brand/room info on the left.
                let wide = ui.available_width() >= 1030.0;
                if wide {
                    ui.horizontal(|ui| {
                        self.render_topbar_left(ui, snap);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            self.render_topbar_actions(ui, snap, true);
                        });
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        self.render_topbar_left(ui, snap);
                        self.render_topbar_actions(ui, snap, false);
                    });
                }
            });
    }

    fn render_update_notice(&mut self, ui: &mut egui::Ui) {
        while let Ok(notice) = self.update_notice_rx.try_recv() {
            if let Some(notice) = notice {
                if self.dismissed_update_version.as_deref() != Some(&notice.version) {
                    self.update_notice = Some(notice);
                }
            }
        }

        while let Ok(result) = self.update_check_rx.try_recv() {
            self.update_checking = false;
            match result {
                Ok(Some(notice)) => {
                    let version = notice.version.clone();
                    self.dismissed_update_version = None;
                    self.update_notice = Some(notice);
                    self.show_toast(format!("Nova versão disponível: v{version}"), ui.ctx());
                }
                Ok(None) => {
                    self.show_toast("Você já está atualizado.", ui.ctx());
                }
                Err(message) => {
                    self.show_toast(
                        format!("Falha ao verificar atualização: {message}"),
                        ui.ctx(),
                    );
                }
            }
        }

        while let Ok(percent) = self.update_progress_rx.try_recv() {
            self.update_progress = Some(percent.min(100));
        }

        while let Ok(result) = self.update_install_rx.try_recv() {
            self.update_installing = false;
            self.update_progress = None;
            match result {
                Ok(version) => {
                    self.update_notice = None;
                    self.update_install_status = Some(UpdateInstallUiStatus::Scheduled(version));
                }
                Err(message) => {
                    self.update_install_status = Some(UpdateInstallUiStatus::Failed(message));
                }
            }
        }

        if let Some(status) = &self.update_install_status {
            let (message, fill, border, color) = match status {
                UpdateInstallUiStatus::Scheduled(version) => (
                    format!(
                        "Atualização v{version} baixada. Será instalada e o app reiniciará ao fechar."
                    ),
                    SUCCESS_BG,
                    SUCCESS,
                    SUCCESS_TEXT,
                ),
                UpdateInstallUiStatus::Failed(message) => (
                    format!("Falha ao atualizar: {message}"),
                    DANGER_BG,
                    DANGER,
                    DANGER_TEXT,
                ),
            };
            egui::Panel::top("update_install_status")
                .frame(
                    egui::Frame::new()
                        .fill(fill)
                        .stroke(Stroke::new(1.0, border))
                        .inner_margin(Margin::symmetric(18, 8)),
                )
                .show(ui, |ui| {
                    ui.label(RichText::new(message).strong().color(color));
                });
            if matches!(
                self.update_install_status.as_ref(),
                Some(UpdateInstallUiStatus::Scheduled(_))
            ) {
                return;
            }
        }

        let Some(notice) = self.update_notice.clone() else {
            return;
        };

        egui::Panel::top("update_notice")
            .frame(
                egui::Frame::new()
                    .fill(ACCENT_BG)
                    .stroke(Stroke::new(1.0, ACCENT))
                    .inner_margin(Margin::symmetric(18, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Nova versão v{} disponível.", notice.version))
                            .strong()
                            .color(ACCENT_TEXT),
                    );
                    if self.update_installing {
                        let percent = self.update_progress.unwrap_or(0);
                        ui.add(
                            egui::ProgressBar::new(f32::from(percent) / 100.0)
                                .text(format!("Baixando atualização… {percent}%"))
                                .desired_width(220.0),
                        );
                    } else if ui
                        .add(theme::primary_button("Atualizar ao fechar"))
                        .clicked()
                    {
                        self.start_update_install(notice.clone(), ui.ctx());
                    }
                    ui.hyperlink_to("Baixar manualmente", update::RELEASES_URL);
                    if !self.update_installing
                        && ui.add(theme::secondary_button("Agora não")).clicked()
                    {
                        self.dismissed_update_version = Some(notice.version.clone());
                        self.update_install_status = None;
                        self.update_notice = None;
                    }
                });
            });
    }

    fn start_update_install(&mut self, notice: UpdateNotice, ctx: &egui::Context) {
        if self.update_installing {
            return;
        }
        self.update_installing = true;
        self.update_install_status = None;
        self.update_progress = Some(0);
        let sender = self.update_install_tx.clone();
        let progress_tx = self.update_progress_tx.clone();
        let repaint = ctx.clone();
        let spawned = thread::Builder::new()
            .name("update-install".to_owned())
            .spawn(move || {
                let progress_repaint = repaint.clone();
                let progress_cb = move |percent: u8| {
                    let _ = progress_tx.send(percent);
                    progress_repaint.request_repaint();
                };
                let result =
                    update::download_and_schedule_update_with_progress(&notice, Some(&progress_cb))
                        .map(|()| notice.version);
                let _ = sender.send(result);
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.update_installing = false;
            self.update_progress = None;
            self.update_install_status = Some(UpdateInstallUiStatus::Failed(
                "Não foi possível iniciar o processo de atualização.".to_owned(),
            ));
        }
    }

    fn render_lobby(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG_PRIMARY))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let top_pad = ((ui.available_height() - 620.0) * 0.38).max(20.0);
                    ui.add_space(top_pad);

                    egui::Frame::new()
                        .fill(BG_SECONDARY)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(28))
                        .shadow(Shadow {
                            offset: [0, 10],
                            blur: 28,
                            spread: 0,
                            color: Color32::from_black_alpha(100),
                        })
                        .show(ui, |ui| {
                            ui.set_width(450.0);

                            ui.label(
                                RichText::new("Entrar em uma sala")
                                    .size(22.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Transmissão P2P nativa de tela e áudio com baixa latência.",
                                )
                                .size(13.5)
                                .color(TEXT_SECONDARY),
                            );
                            ui.add_space(18.0);

                            let parsed_url = parse_signaling_url(&self.prefs.signaling_url);
                            let url_invalid = parsed_url.is_none();
                            let url_insecure = parsed_url
                                .as_ref()
                                .is_some_and(|p| !p.is_secure && !is_local_ws_host(&p.host));
                            let password_chars = self.password_input.trim().chars().count();
                            let password_too_short = password_chars > 0
                                && password_chars < MIN_ROOM_PASSWORD_LENGTH;
                            let password_too_long =
                                password_chars > MAX_ROOM_PASSWORD_LENGTH;
                            let password_invalid = password_too_short || password_too_long;
                            let normalized_room = normalize_room_code(&self.room_input);
                            let room_blank = normalized_room.is_empty();
                            let room_invalid =
                                !room_blank && !is_valid_room_code(&normalized_room);
                            let busy = matches!(snap.connection, ConnectionStatus::Connecting);
                            let can_create = !busy && !url_invalid && !password_invalid;
                            let can_join = can_create && !room_blank && !room_invalid;

                            theme::field_label(ui, "Seu nome");
                            ui.add_space(4.0);
                            let name_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.prefs.display_name)
                                    .id_salt("lobby_display_name")
                                    .hint_text("Como você quer aparecer na sala (opcional)")
                                    .margin(Margin::symmetric(12, 9))
                                    .desired_width(f32::INFINITY),
                            );
                            if name_resp.lost_focus()
                                && ui.ctx().input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                self.show_lobby_server = true;
                                self.lobby_focus_target = Some("signaling_url");
                            }
                            ui.add_space(14.0);

                            theme::field_label(ui, "Código da sala");
                            ui.add_space(4.0);
                            let room_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.room_input)
                                    .id_salt("lobby_room_code")
                                    .hint_text("Ex: ABC123 (para entrar em sala existente)")
                                    .margin(Margin::symmetric(12, 9))
                                    .desired_width(f32::INFINITY),
                            );
                            if self.lobby_focus_target == Some("room_code") {
                                room_resp.request_focus();
                                self.lobby_focus_target = None;
                            }
                            if room_invalid {
                                ui.label(
                                    RichText::new(
                                        "Código da sala inválido (use letras, números, - ou _).",
                                    )
                                    .size(12.0)
                                    .color(DANGER_TEXT),
                                );
                            }
                            if !self.prefs.room_history.is_empty() {
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new("Recentes:")
                                            .size(12.0)
                                            .color(TEXT_MUTED),
                                    );
                                    let history = self.prefs.room_history.clone();
                                    for code in &history {
                                        if ui
                                            .add(theme::secondary_button(code))
                                            .clicked()
                                        {
                                            self.room_input = code.clone();
                                        }
                                    }
                                    if ui.add(theme::secondary_button("Limpar")).clicked() {
                                        self.prefs.room_history.clear();
                                        self.persist_prefs();
                                    }
                                });
                            }
                            ui.add_space(14.0);

                            theme::field_label(ui, "Senha da sala (opcional)");
                            ui.add_space(4.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.password_input)
                                    .password(true)
                                    .hint_text("Mín. 4 caracteres se desejar proteger")
                                    .margin(Margin::symmetric(12, 9))
                                    .desired_width(f32::INFINITY),
                            );
                            if password_too_short {
                                ui.label(
                                    RichText::new(format!(
                                        "A senha precisa ter pelo menos {MIN_ROOM_PASSWORD_LENGTH} caracteres (ou fique vazia)."
                                    ))
                                    .size(12.0)
                                    .color(DANGER_TEXT),
                                );
                            } else if password_too_long {
                                ui.label(
                                    RichText::new(format!(
                                        "A senha pode ter no máximo {MAX_ROOM_PASSWORD_LENGTH} caracteres."
                                    ))
                                    .size(12.0)
                                    .color(DANGER_TEXT),
                                );
                            }
                            ui.add_space(18.0);

                            ui.columns(2, |cols| {
                                let create_btn = theme::primary_button("Criar Vazia")
                                    .min_size(Vec2::new(cols[0].available_width(), 38.0));
                                if cols[0].add_enabled(can_create, create_btn).clicked() {
                                    self.pending_auto_stream = None;
                                    self.record_entry_histories(None);
                                    self.persist_prefs();
                                    self.session.send(SessionCommand::JoinOrCreate {
                                        signaling_url: self.prefs.signaling_url.trim().to_owned(),
                                        room_code: None,
                                        display_name: self.prefs.display_name.clone(),
                                        password: Some(self.password_input.clone()),
                                    });
                                }

                                let join_btn = theme::secondary_button("Entrar")
                                    .min_size(Vec2::new(cols[1].available_width(), 38.0));
                                if cols[1].add_enabled(can_join, join_btn).clicked() {
                                    self.pending_auto_stream = None;
                                    let join_code = self.room_input.clone();
                                    self.record_entry_histories(Some(&join_code));
                                    self.persist_prefs();
                                    self.session.send(SessionCommand::JoinOrCreate {
                                        signaling_url: self.prefs.signaling_url.trim().to_owned(),
                                        room_code: Some(join_code),
                                        display_name: self.prefs.display_name.clone(),
                                        password: Some(self.password_input.clone()),
                                    });
                                }
                            });
                            ui.add_space(8.0);
                            ui.columns(2, |cols| {
                                let create_stream_btn =
                                    theme::success_button("Criar e Transmitir")
                                        .min_size(Vec2::new(cols[0].available_width(), 38.0));
                                if cols[0]
                                    .add_enabled(can_create, create_stream_btn)
                                    .clicked()
                                {
                                    self.record_entry_histories(None);
                                    self.persist_prefs();
                                    self.open_picker(PickerIntent::CreateAndStream);
                                }

                                let join_stream_btn = theme::secondary_button("Entrar e Transmitir")
                                    .min_size(Vec2::new(cols[1].available_width(), 38.0));
                                if cols[1].add_enabled(can_join, join_stream_btn).clicked() {
                                    let join_code = self.room_input.clone();
                                    self.record_entry_histories(Some(&join_code));
                                    self.persist_prefs();
                                    self.open_picker(PickerIntent::JoinAndStream);
                                }
                            });

                            ui.add_space(12.0);
                            let server_toggle = if self.show_lobby_server {
                                "▾ Servidor de sinalização"
                            } else {
                                "▸ Servidor de sinalização"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(server_toggle)
                                            .size(12.5)
                                            .color(TEXT_MUTED),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE),
                                )
                                .clicked()
                            {
                                self.show_lobby_server = !self.show_lobby_server;
                            }
                            if self.show_lobby_server {
                                ui.add_space(4.0);
                                let url_resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.prefs.signaling_url)
                                        .id_salt("lobby_signaling_url")
                                        .margin(Margin::symmetric(10, 7))
                                        .desired_width(f32::INFINITY),
                                );
                                if url_invalid {
                                    ui.label(
                                        RichText::new(
                                            "URL de sinalização inválida. Use ws:// ou wss:// com host.",
                                        )
                                        .size(12.0)
                                        .color(DANGER_TEXT),
                                    );
                                } else if url_insecure {
                                    ui.label(
                                        RichText::new(
                                            "Aviso: ws:// fora de localhost não é criptografado.",
                                        )
                                        .size(12.0)
                                        .color(WARNING_TEXT),
                                    );
                                }
                                if self.lobby_focus_target == Some("signaling_url") {
                                    url_resp.request_focus();
                                    self.lobby_focus_target = None;
                                }
                                if url_resp.lost_focus()
                                    && ui.ctx().input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    self.lobby_focus_target = Some("room_code");
                                }
                                if !self.prefs.signaling_history.is_empty() {
                                    ui.add_space(6.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new("Recentes:")
                                                .size(12.0)
                                                .color(TEXT_MUTED),
                                        );
                                        let history = self.prefs.signaling_history.clone();
                                        for url in &history {
                                            if ui
                                                .add(theme::secondary_button(url))
                                                .clicked()
                                            {
                                                self.prefs.signaling_url = url.clone();
                                            }
                                        }
                                    });
                                }
                            }

                            ui.add_space(12.0);
                            if ui
                                .add(theme::secondary_button("Copiar diagnóstico"))
                                .clicked()
                            {
                                let report = snap.diagnostics.format_report(
                                    &self.prefs.signaling_url,
                                    snap.room_code.as_deref(),
                                    snap.local_peer_id.as_deref(),
                                    snap.quality,
                                    snap.peers.len() + 1,
                                );
                                ui.ctx().copy_text(report);
                                self.show_toast("Diagnóstico copiado!", ui.ctx());
                            }

                            if busy {
                                ui.add_space(12.0);
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(
                                        RichText::new("Conectando ao servidor…")
                                            .color(TEXT_SECONDARY),
                                    );
                                });
                            }

                            if let Some(err) = &snap.status_error {
                                ui.add_space(12.0);
                                egui::Frame::new()
                                    .fill(DANGER_BG)
                                    .stroke(Stroke::new(1.0, DANGER))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(RichText::new(err).color(DANGER_TEXT));
                                    });
                            }
                        });
                });
            });
    }

    fn render_reconnect_banner(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        let ConnectionStatus::Reconnecting { attempt, delay_ms } = snap.connection else {
            return;
        };
        let seconds = ((delay_ms as f64) / 1000.0).ceil() as u64;
        egui::Panel::top("reconnect_banner")
            .frame(
                egui::Frame::new()
                    .fill(WARNING_BG)
                    .stroke(Stroke::new(1.0, WARNING_TEXT))
                    .inner_margin(Margin::symmetric(18, 8)),
            )
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "Reconectando… tentativa {attempt} • próxima tentativa em ~{seconds}s"
                    ))
                    .strong()
                    .color(WARNING_TEXT),
                );
            });
    }

    fn render_participants_bar(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        egui::Panel::top("participants_bar")
            .frame(
                egui::Frame::new()
                    .fill(BG_SECONDARY)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Participantes").size(12.5).color(TEXT_MUTED));

                    let local_name = if snap.display_name.trim().is_empty() {
                        "Você"
                    } else {
                        snap.display_name.as_str()
                    };
                    let local_state = if snap.is_streaming && self.show_local_preview {
                        "ao vivo"
                    } else if snap.is_streaming {
                        "oculta"
                    } else {
                        "conectando"
                    };
                    let local_fill = if snap.is_streaming {
                        DANGER_BG
                    } else {
                        BG_TERTIARY
                    };
                    let local_color = if snap.is_streaming {
                        DANGER_TEXT
                    } else {
                        TEXT_SECONDARY
                    };
                    let local_btn = egui::Button::new(
                        RichText::new(format!("{local_name} • {local_state}"))
                            .strong()
                            .color(local_color),
                    )
                    .fill(local_fill)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(255));
                    if ui.add(local_btn).clicked() {
                        self.show_local_preview = !self.show_local_preview;
                    }

                    for peer in &snap.peers {
                        let (state, fill, color) = if peer.hidden {
                            ("oculta", BG_TERTIARY, TEXT_SECONDARY)
                        } else if peer.is_streaming {
                            ("ao vivo", DANGER_BG, DANGER_TEXT)
                        } else {
                            ("conectando", WARNING_BG, WARNING_TEXT)
                        };
                        let btn = egui::Button::new(
                            RichText::new(format!("{} • {state}", peer.display_name))
                                .strong()
                                .color(color),
                        )
                        .fill(fill)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(255));
                        if ui.add(btn).clicked() {
                            self.session.send(SessionCommand::SetPeerHidden {
                                peer_id: peer.peer_id.clone(),
                                hidden: !peer.hidden,
                            });
                        }
                    }

                    let hidden_count = snap.peers.iter().filter(|p| p.hidden).count();
                    let show_all_label = format!("Mostrar todas ({hidden_count})");
                    if hidden_count > 0
                        && ui.add(theme::secondary_button(&show_all_label)).clicked()
                    {
                        let ids: Vec<String> = snap
                            .peers
                            .iter()
                            .filter(|p| p.hidden)
                            .map(|p| p.peer_id.clone())
                            .collect();
                        for peer_id in ids {
                            self.session.send(SessionCommand::SetPeerHidden {
                                peer_id,
                                hidden: false,
                            });
                        }
                    }
                });
            });
    }

    fn render_stage(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        // Bottom docked stream control bar
        egui::Panel::bottom("control_dock")
            .frame(
                egui::Frame::new()
                    .fill(BG_SECONDARY)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Fonte").size(12.5).color(TEXT_SECONDARY));
                    let selected_label = self
                        .sources
                        .iter()
                        .find(|s| s.id == self.selected_source_id)
                        .map(|s| s.name.as_str())
                        .unwrap_or("Nenhuma fonte");

                    let prev_source_id = self.selected_source_id.clone();
                    egui::ComboBox::from_id_salt("video_source_combo")
                        .selected_text(selected_label)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for src in &self.sources {
                                let prefix = match src.kind {
                                    SourceKind::Monitor => "[Tela] ",
                                    SourceKind::Window => "[Janela] ",
                                };
                                ui.selectable_value(
                                    &mut self.selected_source_id,
                                    src.id.clone(),
                                    format!("{prefix}{}", src.name),
                                );
                            }
                        });
                    if self.selected_source_id != prev_source_id {
                        self.sync_audio_to_selected_source();
                    }

                    if ui.add(theme::secondary_button("Atualizar")).clicked() {
                        self.refresh_sources();
                    }

                    ui.add_space(6.0);
                    ui.label(RichText::new("Qualidade").size(12.5).color(TEXT_SECONDARY));
                    let mut quality = self.prefs.quality;
                    egui::ComboBox::from_id_salt("quality_combo")
                        .selected_text(quality.label())
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for preset in QualityPreset::ALL {
                                ui.selectable_value(&mut quality, preset, preset.label());
                            }
                        });
                    if quality != self.prefs.quality {
                        self.prefs.quality = quality;
                        self.persist_prefs();
                        self.session.send(SessionCommand::SetQuality(quality));
                    }

                    ui.add_space(6.0);
                    ui.label(RichText::new("Áudio").size(12.5).color(TEXT_SECONDARY));
                    let prev_audio_mode = self.audio_mode;
                    egui::ComboBox::from_id_salt("audio_mode_combo")
                        .selected_text(match self.audio_mode {
                            AudioCaptureMode::System => "Sistema",
                            AudioCaptureMode::App(_) => "App isolado",
                            AudioCaptureMode::None => "Sem áudio",
                        })
                        .width(110.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.audio_mode,
                                AudioCaptureMode::System,
                                "Sistema",
                            );
                            if supports_app_audio_isolation() {
                                let app_pid = self
                                    .selected_audio_pid
                                    .filter(|pid| self.audio_apps.iter().any(|a| a.pid == *pid))
                                    .or_else(|| {
                                        find_matching_audio_pid(
                                            &self.selected_source_id,
                                            &self.audio_apps,
                                        )
                                    })
                                    .or_else(|| self.audio_apps.first().map(|a| a.pid))
                                    .unwrap_or(0);
                                let is_app_mode =
                                    matches!(self.audio_mode, AudioCaptureMode::App(_));
                                if ui.selectable_label(is_app_mode, "App isolado").clicked() {
                                    self.selected_audio_pid = (app_pid != 0).then_some(app_pid);
                                    self.audio_mode = AudioCaptureMode::App(app_pid);
                                }
                            }
                            ui.selectable_value(
                                &mut self.audio_mode,
                                AudioCaptureMode::None,
                                "Sem áudio",
                            );
                        });
                    if self.audio_mode != prev_audio_mode {
                        self.audio_mode_touched = true;
                    }

                    if let AudioCaptureMode::App(current_pid) = self.audio_mode {
                        let selected_app_text = self
                            .audio_apps
                            .iter()
                            .find(|a| a.pid == current_pid)
                            .map(format_audio_app_label)
                            .unwrap_or_else(|| "Nenhum app".to_owned());

                        egui::ComboBox::from_id_salt("audio_app_combo")
                            .selected_text(selected_app_text)
                            .width(190.0)
                            .show_ui(ui, |ui| {
                                if self.audio_apps.is_empty() {
                                    ui.label(
                                        RichText::new("Nenhum app encontrado").color(TEXT_MUTED),
                                    );
                                } else {
                                    for app in &self.audio_apps {
                                        let label = format_audio_app_label(app);
                                        if ui
                                            .selectable_label(current_pid == app.pid, label)
                                            .clicked()
                                        {
                                            self.selected_audio_pid = Some(app.pid);
                                            self.audio_mode = AudioCaptureMode::App(app.pid);
                                            self.audio_mode_touched = true;
                                        }
                                    }
                                }
                            });
                    }

                    // Right-aligned buttons only fit on very wide windows;
                    // otherwise they flow inline and wrap instead of
                    // overlapping the source/audio controls on the left.
                    let dock_wide = ui.available_width() >= 1500.0;
                    let mut render_stream_buttons = |ui: &mut egui::Ui| {
                        if snap.is_streaming {
                            if ui
                                .add(
                                    theme::danger_button("Parar transmissão")
                                        .min_size(Vec2::new(138.0, 32.0)),
                                )
                                .clicked()
                            {
                                self.session.send(SessionCommand::StopStream);
                            }
                            let preview_label = if self.show_local_preview {
                                "Ocultar preview"
                            } else {
                                "Mostrar preview"
                            };
                            if ui.add(theme::secondary_button(preview_label)).clicked() {
                                self.show_local_preview = !self.show_local_preview;
                            }
                            if ui.add(theme::secondary_button("Trocar")).clicked() {
                                self.open_picker(PickerIntent::ChangeStream);
                            }
                        } else {
                            let can_start = !self.selected_source_id.is_empty()
                                && !matches!(self.audio_mode, AudioCaptureMode::App(0));
                            if ui
                                .add_enabled(
                                    can_start,
                                    theme::success_button("Transmitir")
                                        .min_size(Vec2::new(118.0, 32.0)),
                                )
                                .clicked()
                            {
                                let source_id = self.selected_source_id.clone();
                                self.remember_capture(
                                    &source_id,
                                    self.prefs.quality,
                                    self.audio_mode,
                                );
                                self.persist_prefs();
                                self.session.send(SessionCommand::StartStream {
                                    source_id,
                                    quality: self.prefs.quality,
                                    audio_mode: self.audio_mode,
                                });
                            }
                            if ui.add(theme::secondary_button("Transmitir…")).clicked() {
                                self.open_picker(PickerIntent::ChangeStream);
                            }
                            if let Some(last) = self.prefs.last_capture.clone() {
                                if let Some(source) =
                                    resolve_retransmit_source(&last, &self.sources).cloned()
                                {
                                    let label = format!("Transmitir de novo: {}", source.name);
                                    if ui.add(theme::success_button(&label)).clicked() {
                                        self.selected_source_id = source.id.clone();
                                        self.audio_mode = last.audio_mode;
                                        if let AudioCaptureMode::App(pid) = last.audio_mode {
                                            self.selected_audio_pid = Some(pid);
                                        }
                                        self.audio_mode_touched = true;
                                        self.remember_capture(
                                            &source.id.clone(),
                                            last.quality,
                                            last.audio_mode,
                                        );
                                        self.persist_prefs();
                                        self.session.send(SessionCommand::StartStream {
                                            source_id: source.id.clone(),
                                            quality: last.quality,
                                            audio_mode: last.audio_mode,
                                        });
                                    }
                                }
                            }
                        }
                    };
                    if dock_wide {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            render_stream_buttons(ui);
                        });
                    } else {
                        render_stream_buttons(ui);
                    }
                });

                if let Some(err) = &snap.status_error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).size(12.5).color(DANGER_TEXT));
                } else if let Some(toast) = &self.toast {
                    ui.add_space(4.0);
                    let dismissed = ui
                        .add(
                            egui::Label::new(
                                RichText::new(&toast.text).size(12.5).color(ACCENT_TEXT),
                            )
                            .sense(egui::Sense::click()),
                        )
                        .clicked();
                    if dismissed {
                        self.toast = None;
                    }
                }
            });

        // Main responsive full-bleed stage
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_PRIMARY)
                    .inner_margin(Margin::same(12)),
            )
            .show(ui, |ui| {
                let streaming_peers: Vec<&RemotePeerView> =
                    snap.peers.iter().filter(|p| p.is_streaming).collect();

                if let Some(focused_id) = self.focused_peer_id.clone() {
                    if let Some(peer) = streaming_peers.iter().find(|p| p.peer_id == focused_id) {
                        let size = ui.available_size();
                        ui.allocate_ui(size, |ui| {
                            self.render_remote_tile(ui, peer, true);
                        });
                        return;
                    }
                    self.focused_peer_id = None;
                }

                let show_preview = snap.is_streaming && self.show_local_preview;
                let total_tiles = snap.peers.len() + usize::from(show_preview);

                if total_tiles == 0 {
                    ui.centered_and_justified(|ui| {
                        egui::Frame::new()
                            .fill(BG_SECONDARY)
                            .stroke(Stroke::new(1.0, BORDER))
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(Margin::symmetric(28, 22))
                            .show(ui, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new("Nenhuma transmissão ativa")
                                            .size(17.0)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(
                                            "Escolha uma tela ou janela na barra abaixo e clique em \"Transmitir\".",
                                        )
                                        .size(13.5)
                                        .color(TEXT_SECONDARY),
                                    );
                                });
                            });
                    });
                    return;
                }

                let avail = ui.available_size();
                let (cols, rows) = compute_grid_layout(total_tiles, avail);
                let gap = 12.0;
                let tile_w = ((avail.x - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);
                let tile_h = ((avail.y - gap * (rows as f32 - 1.0)) / rows as f32).max(160.0);

                // Collect tile descriptors so we lay out exact rows with zero scrollbars.
                enum TileKind<'a> {
                    Remote(&'a RemotePeerView),
                    LocalPreview,
                }
                let mut tiles: Vec<TileKind<'_>> =
                    snap.peers.iter().map(TileKind::Remote).collect();
                if show_preview {
                    tiles.push(TileKind::LocalPreview);
                }

                ui.spacing_mut().item_spacing = Vec2::splat(gap);
                for row_tiles in tiles.chunks(cols) {
                    ui.horizontal(|ui| {
                        for tile in row_tiles {
                            ui.allocate_ui_with_layout(
                                Vec2::new(tile_w, tile_h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| match tile {
                                    TileKind::Remote(peer) => {
                                        self.render_remote_tile(ui, peer, false);
                                    }
                                    TileKind::LocalPreview => {
                                        self.render_local_preview_tile(
                                            ui,
                                            &snap.local_preview_slot,
                                            snap,
                                        );
                                    }
                                },
                            );
                        }
                    });
                }
            });
    }

    fn render_peer_header_info(ui: &mut egui::Ui, peer: &RemotePeerView, compact: bool) {
        let (state_label, state_bg, state_border, state_color, dot_color) = match peer.rtc_state {
            PeerRtcState::Connecting => (
                "Conectando",
                WARNING_BG,
                WARNING_TEXT,
                WARNING_TEXT,
                WARNING_TEXT,
            ),
            PeerRtcState::Connected => ("Conectado", SUCCESS_BG, SUCCESS, SUCCESS_TEXT, SUCCESS),
            PeerRtcState::Failed => ("Falha", DANGER_BG, DANGER, DANGER_TEXT, DANGER),
        };
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot_rect.center(), 4.0, dot_color);
        if peer.is_streaming {
            theme::pill_badge(ui, "AO VIVO", DANGER_BG, DANGER, DANGER_TEXT);
        }
        theme::pill_badge(ui, state_label, state_bg, state_border, state_color);
        let display_name = truncate_for_header(&peer.display_name, 20);
        let name_resp = ui.label(
            RichText::new(&display_name)
                .size(14.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        if display_name != peer.display_name {
            name_resp.on_hover_text(peer.display_name.clone());
        }
        if let Some(full_badge) = format_stats_badge(&peer.stats) {
            if compact {
                let short_badge =
                    format_stats_badge_short(&peer.stats).unwrap_or_else(|| full_badge.clone());
                let badge_resp =
                    theme::pill_badge(ui, &short_badge, BG_TERTIARY, BORDER, TEXT_SECONDARY);
                if short_badge != full_badge {
                    badge_resp.on_hover_text(full_badge);
                }
            } else {
                theme::pill_badge(ui, &full_badge, BG_TERTIARY, BORDER, TEXT_SECONDARY);
            }
        }
    }

    fn render_peer_header_actions(
        &mut self,
        ui: &mut egui::Ui,
        peer: &RemotePeerView,
        is_focused: bool,
        reverse: bool,
    ) {
        #[derive(Clone, Copy)]
        enum Action {
            Volume,
            Mute,
            Pip,
            Fullscreen,
            Focus,
            Hide,
        }
        // `reverse` is used inside a right-to-left layout on wide tiles:
        // the first item added ends up rightmost.
        let order = if reverse {
            [
                Action::Hide,
                Action::Focus,
                Action::Fullscreen,
                Action::Pip,
                Action::Mute,
                Action::Volume,
            ]
        } else {
            [
                Action::Volume,
                Action::Mute,
                Action::Pip,
                Action::Fullscreen,
                Action::Focus,
                Action::Hide,
            ]
        };
        for action in order {
            match action {
                Action::Volume => self.render_peer_volume(ui, peer),
                Action::Mute => {
                    let mute_label = if peer.muted { "Desmutar" } else { "Mutar" };
                    if ui.add(theme::secondary_button(mute_label)).clicked() {
                        self.session.send(SessionCommand::SetPeerAudio {
                            peer_id: peer.peer_id.clone(),
                            muted: !peer.muted,
                            volume: peer.volume,
                        });
                    }
                }
                Action::Pip => {
                    let pip_label = if self.pip_peer_id.as_deref() == Some(peer.peer_id.as_str()) {
                        "Fechar PiP"
                    } else {
                        "PiP"
                    };
                    if ui.add(theme::secondary_button(pip_label)).clicked() {
                        if self.pip_peer_id.as_deref() == Some(peer.peer_id.as_str()) {
                            self.pip_peer_id = None;
                        } else {
                            self.pip_peer_id = Some(peer.peer_id.clone());
                        }
                    }
                }
                Action::Fullscreen => {
                    let fs_label = if self.window_fullscreen
                        && self.focused_peer_id.as_deref() == Some(peer.peer_id.as_str())
                    {
                        "Sair da tela cheia"
                    } else {
                        "Tela cheia"
                    };
                    if ui.add(theme::secondary_button(fs_label)).clicked() {
                        self.toggle_fullscreen_for_peer(&peer.peer_id, ui.ctx());
                    }
                }
                Action::Focus => {
                    let focus_label = if is_focused { "Grade" } else { "Focar" };
                    if ui.add(theme::secondary_button(focus_label)).clicked() {
                        self.focused_peer_id = if is_focused {
                            None
                        } else {
                            Some(peer.peer_id.clone())
                        };
                    }
                }
                Action::Hide => {
                    let hide_label = if peer.hidden { "Mostrar" } else { "Ocultar" };
                    if ui.add(theme::secondary_button(hide_label)).clicked() {
                        self.session.send(SessionCommand::SetPeerHidden {
                            peer_id: peer.peer_id.clone(),
                            hidden: !peer.hidden,
                        });
                    }
                }
            }
        }
    }

    fn render_peer_volume(&mut self, ui: &mut egui::Ui, peer: &RemotePeerView) {
        // Fixed-width allocation so the slider never gets squeezed to a
        // sliver when the header runs out of horizontal space.
        ui.allocate_ui_with_layout(
            Vec2::new(132.0, 32.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new(format!(
                        "{}%",
                        (peer.volume.clamp(0.0, 1.0) * 100.0).round() as u32
                    ))
                    .size(12.0)
                    .color(TEXT_MUTED),
                );
                let mut vol = peer.volume.clamp(0.0, 1.0);
                ui.spacing_mut().slider_width = 84.0;
                let slider_resp = ui.add(
                    egui::Slider::new(&mut vol, 0.0..=1.0)
                        .step_by(0.05)
                        .show_value(false),
                );
                if slider_resp.changed() {
                    self.session.send(SessionCommand::SetPeerAudioPreview {
                        peer_id: peer.peer_id.clone(),
                        muted: peer.muted,
                        volume: vol,
                    });
                }
                if slider_resp.drag_stopped() {
                    self.session.send(SessionCommand::SetPeerAudio {
                        peer_id: peer.peer_id.clone(),
                        muted: peer.muted,
                        volume: vol,
                    });
                }
            },
        );
    }

    fn render_remote_tile(&mut self, ui: &mut egui::Ui, peer: &RemotePeerView, is_focused: bool) {
        let avail = ui.available_size();
        egui::Frame::new()
            .fill(BG_VIDEO)
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(0))
            .show(ui, |ui| {
                ui.set_min_size(avail);
                ui.set_max_size(avail);

                // Tile header bar. Wide tiles fit everything on one line
                // (actions right-aligned); narrower tiles (e.g. the 2-up
                // grid) move the actions to a second row instead of letting
                // them collide with the name/stats and squeeze the slider.
                let compact_header = avail.x < 1400.0;
                egui::Frame::new()
                    .fill(BG_SECONDARY)
                    .corner_radius(CornerRadius {
                        nw: 12,
                        ne: 12,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_min_width((avail.x - 24.0).max(0.0));
                        if compact_header {
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    Self::render_peer_header_info(ui, peer, true);
                                });
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    self.render_peer_header_actions(ui, peer, is_focused, false);
                                });
                            });
                        } else {
                            ui.horizontal(|ui| {
                                Self::render_peer_header_info(ui, peer, false);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        self.render_peer_header_actions(ui, peer, is_focused, true);
                                    },
                                );
                            });
                        }
                    });

                // Video canvas
                if !peer.is_streaming {
                    let placeholder_state = match peer.rtc_state {
                        PeerRtcState::Connecting => "Conectando…",
                        PeerRtcState::Connected => "Conectado",
                        PeerRtcState::Failed => "Falha na conexão",
                    };
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(&peer.display_name)
                                    .size(16.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(placeholder_state)
                                    .size(13.5)
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                } else if peer.hidden {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("Transmissão oculta (vídeo pausado no transmissor)")
                                .size(13.5)
                                .color(TEXT_MUTED),
                        );
                    });
                } else {
                    Self::draw_video_slot(&mut self.textures, ui, &peer.peer_id, &peer.frame_slot);
                }
            });
    }

    fn render_local_preview_tile(
        &mut self,
        ui: &mut egui::Ui,
        slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
        snap: &SessionSnapshot,
    ) {
        let avail = ui.available_size();
        egui::Frame::new()
            .fill(BG_VIDEO)
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(0))
            .show(ui, |ui| {
                ui.set_min_size(avail);
                ui.set_max_size(avail);

                egui::Frame::new()
                    .fill(BG_SECONDARY)
                    .corner_radius(CornerRadius {
                        nw: 12,
                        ne: 12,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_min_width((avail.x - 24.0).max(0.0));
                        ui.horizontal_wrapped(|ui| {
                            theme::pill_badge(ui, "VOCÊ", ACCENT_BG, ACCENT, ACCENT_TEXT);
                            ui.label(
                                RichText::new("Sua transmissão (preview local)")
                                    .size(14.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            let peers_total = snap.peers.len() + 1;
                            let (badge, tooltip) =
                                format_effective_quality_badge(snap.quality, peers_total);
                            theme::pill_badge(ui, &badge, BG_TERTIARY, BORDER, TEXT_SECONDARY)
                                .on_hover_text(tooltip);
                        });
                    });

                Self::draw_video_slot(&mut self.textures, ui, "__local_preview__", slot);
            });
    }

    fn render_picker_tile(&mut self, ui: &mut egui::Ui, source: &VideoSource) -> bool {
        let selected = self.picker_selected_id.as_deref() == Some(source.id.as_str());
        let mut double_clicked = false;
        ui.allocate_ui_with_layout(
            Vec2::new(180.0, 140.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                let resp = egui::Frame::new()
                    .fill(if selected { BG_TERTIARY } else { BG_VIDEO })
                    .stroke(Stroke::new(
                        if selected { 2.0 } else { 1.0 },
                        if selected { ACCENT } else { BORDER },
                    ))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(164.0, 124.0));
                        ui.set_max_size(Vec2::new(164.0, 124.0));
                        ui.vertical_centered(|ui| {
                            if let Some(tex) = self.thumbs.get(&source.id) {
                                let size = tex.resolution_vec2();
                                let w = 164.0;
                                let h = (size.y / size.x.max(1.0) * w).clamp(8.0, 92.0);
                                ui.image((tex.id(), Vec2::new(w, h)));
                            } else {
                                ui.allocate_ui(Vec2::new(164.0, 64.0), |ui| {
                                    ui.centered_and_justified(|ui| {
                                        ui.label(
                                            RichText::new("Sem prévia")
                                                .size(12.0)
                                                .color(TEXT_MUTED),
                                        );
                                    });
                                });
                            }
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(&source.name)
                                    .size(12.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            if source.width > 0 && source.height > 0 {
                                ui.label(
                                    RichText::new(format!("{}×{}", source.width, source.height))
                                        .size(11.0)
                                        .color(TEXT_MUTED),
                                );
                            }
                        });
                    })
                    .response
                    .interact(egui::Sense::click());
                if resp.clicked() {
                    self.picker_selected_id = Some(source.id.clone());
                    self.sync_picker_audio_to_selected_source();
                }
                if resp.double_clicked() {
                    self.picker_selected_id = Some(source.id.clone());
                    self.sync_picker_audio_to_selected_source();
                    double_clicked = true;
                }
            },
        );
        double_clicked
    }

    fn render_picker(&mut self, ctx: &egui::Context) {
        if !self.show_picker {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.close_picker();
            return;
        }
        self.poll_picker_thumbs(ctx);
        if !self.show_picker {
            return;
        }

        let previous_tab = self.picker_tab;
        let previous_selected = self.picker_selected_id.clone();

        let filtered_for_arrows = self.picker_filtered_sources();
        let arrow_delta = if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
            Some(-1_i32)
        } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            Some(1_i32)
        } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
            Some(-(self.picker_cols as i32))
        } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            Some(self.picker_cols as i32)
        } else {
            None
        };
        if let Some(delta) = arrow_delta {
            if !filtered_for_arrows.is_empty() {
                let current_idx = self
                    .picker_selected_id
                    .as_ref()
                    .and_then(|id| filtered_for_arrows.iter().position(|s| &s.id == id))
                    .unwrap_or(0);
                let new_idx = (current_idx as i32 + delta)
                    .clamp(0, filtered_for_arrows.len() as i32 - 1)
                    as usize;
                self.picker_selected_id = Some(filtered_for_arrows[new_idx].id.clone());
            }
        }
        if self.picker_selected_id != previous_selected {
            self.sync_picker_audio_to_selected_source();
        }

        let filtered = self.picker_filtered_sources();
        let audio_apps = self.audio_apps.clone();
        let monitors_count = self
            .sources
            .iter()
            .filter(|s| s.kind == SourceKind::Monitor)
            .count();
        let windows_count = self
            .sources
            .iter()
            .filter(|s| s.kind == SourceKind::Window)
            .count();
        let mut should_confirm = false;
        let mut should_cancel = false;

        egui::Window::new("Escolher fonte para transmitir")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(true)
            .default_width(760.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.picker_tab == PickerTab::Monitors,
                            format!("Telas ({monitors_count})"),
                        )
                        .clicked()
                    {
                        self.picker_tab = PickerTab::Monitors;
                    }
                    if ui
                        .selectable_label(
                            self.picker_tab == PickerTab::Windows,
                            format!("Janelas ({windows_count})"),
                        )
                        .clicked()
                    {
                        self.picker_tab = PickerTab::Windows;
                    }
                });
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.picker_query)
                        .hint_text("Buscar por nome…")
                        .margin(Margin::symmetric(12, 8))
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(8.0);

                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.label(RichText::new("Nenhuma fonte encontrada.").color(TEXT_MUTED));
                        } else {
                            let cols = (((ui.available_width() + 10.0) / 190.0).floor() as usize)
                                .clamp(1, 8);
                            self.picker_cols = cols;
                            for row in filtered.chunks(cols) {
                                ui.horizontal(|ui| {
                                    for source in row {
                                        if self.render_picker_tile(ui, source) {
                                            should_confirm = true;
                                        }
                                    }
                                });
                                ui.add_space(10.0);
                            }
                        }
                    });

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Áudio").strong().color(TEXT_PRIMARY));
                let prev_audio_mode = self.picker_audio_mode;
                ui.horizontal(|ui| {
                    ui.radio_value(
                        &mut self.picker_audio_mode,
                        AudioCaptureMode::None,
                        "Sem áudio",
                    );
                    ui.radio_value(
                        &mut self.picker_audio_mode,
                        AudioCaptureMode::System,
                        "Sistema",
                    );
                    if supports_app_audio_isolation() {
                        let app_value = match self.picker_audio_mode {
                            AudioCaptureMode::App(pid) => pid,
                            _ => self
                                .picker_app_pid
                                .filter(|pid| *pid != 0)
                                .or_else(|| audio_apps.first().map(|a| a.pid))
                                .unwrap_or(0),
                        };
                        ui.radio_value(
                            &mut self.picker_audio_mode,
                            AudioCaptureMode::App(app_value),
                            "Aplicativo",
                        );
                    } else {
                        ui.add_enabled(false, egui::RadioButton::new(false, "Aplicativo"))
                            .on_hover_text(
                                "O áudio isolado por aplicativo não é suportado nesta plataforma.",
                            );
                    }
                });
                if self.picker_audio_mode != prev_audio_mode {
                    self.picker_audio_touched = true;
                    if let AudioCaptureMode::App(pid) = self.picker_audio_mode {
                        self.picker_app_pid = (pid != 0).then_some(pid);
                    }
                }
                if let AudioCaptureMode::App(current_pid) = self.picker_audio_mode {
                    let selected_app_text = audio_apps
                        .iter()
                        .find(|a| a.pid == current_pid)
                        .map(format_audio_app_label)
                        .unwrap_or_else(|| "Nenhum app".to_owned());
                    egui::ComboBox::from_id_salt("picker_audio_app_combo")
                        .selected_text(selected_app_text)
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            if audio_apps.is_empty() {
                                ui.label(RichText::new("Nenhum app encontrado").color(TEXT_MUTED));
                            } else {
                                for app in &audio_apps {
                                    let label = format_audio_app_label(app);
                                    if ui.selectable_label(current_pid == app.pid, label).clicked()
                                    {
                                        self.picker_app_pid = Some(app.pid);
                                        self.picker_audio_mode = AudioCaptureMode::App(app.pid);
                                        self.picker_audio_touched = true;
                                    }
                                }
                            }
                        });
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Qualidade").color(TEXT_SECONDARY));
                    egui::ComboBox::from_id_salt("picker_quality_combo")
                        .selected_text(self.picker_quality.label())
                        .width(140.0)
                        .show_ui(ui, |ui| {
                            for preset in QualityPreset::ALL {
                                ui.selectable_value(
                                    &mut self.picker_quality,
                                    preset,
                                    preset.label(),
                                );
                            }
                        });
                });

                ui.add_space(10.0);
                ui.separator();
                let source_name = self
                    .picker_selected_id
                    .as_ref()
                    .and_then(|id| self.sources.iter().find(|s| &s.id == id))
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| "Nenhuma fonte".to_owned());
                let audio_label = match self.effective_picker_audio_mode() {
                    AudioCaptureMode::None => "Sem áudio".to_owned(),
                    AudioCaptureMode::System => "Áudio do sistema".to_owned(),
                    AudioCaptureMode::App(pid) => audio_apps
                        .iter()
                        .find(|a| a.pid == pid)
                        .map(|a| format!("Áudio do app {}", a.app_name))
                        .unwrap_or_else(|| "Áudio do app".to_owned()),
                };
                let block_reason = self.picker_block_reason();
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "{source_name} • {audio_label} • {}",
                        self.picker_quality.label()
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                block_reason.is_none(),
                                theme::success_button("Iniciar Transmissão"),
                            )
                            .clicked()
                        {
                            should_confirm = true;
                        }
                        if ui.add(theme::secondary_button("Cancelar")).clicked() {
                            should_cancel = true;
                        }
                    });
                });
                if let Some(reason) = &block_reason {
                    ui.label(RichText::new(reason).size(12.5).color(DANGER_TEXT));
                }
            });

        if should_cancel {
            self.close_picker();
            return;
        }
        if self.picker_tab != previous_tab {
            let selected_in_tab = self.picker_selected_id.as_ref().is_some_and(|id| {
                self.sources
                    .iter()
                    .any(|s| &s.id == id && s.kind == self.picker_tab.kind())
            });
            if !selected_in_tab {
                self.picker_selected_id = self
                    .sources
                    .iter()
                    .find(|s| s.kind == self.picker_tab.kind())
                    .map(|s| s.id.clone());
            }
            self.sync_picker_audio_to_selected_source();
            self.spawn_picker_thumbs(self.picker_tab);
        }
        if should_confirm {
            self.confirm_picker();
        }
    }

    fn toggle_fullscreen_for_peer(&mut self, peer_id: &str, ctx: &egui::Context) {
        let active = self.window_fullscreen && self.focused_peer_id.as_deref() == Some(peer_id);
        if active {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            self.window_fullscreen = false;
        } else {
            self.focused_peer_id = Some(peer_id.to_owned());
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
            self.window_fullscreen = true;
        }
    }

    fn exit_fullscreen(&mut self, ctx: &egui::Context) {
        if self.window_fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            self.window_fullscreen = false;
        }
    }

    /// Mini-janela flutuante (PiP) sempre no topo com o stream do peer.
    /// Equivalente nativo do PiP do browser: viewport secundária `always_on_top`.
    fn render_pip_viewport(&mut self, ctx: &egui::Context, snap: &SessionSnapshot) {
        let Some(pip_id) = self.pip_peer_id.clone() else {
            self.pip_was_open = false;
            return;
        };
        let Some(peer) = snap.peers.iter().find(|p| p.peer_id == pip_id) else {
            // Peer saiu da sala: fecha o PiP sozinho e descarta a textura.
            self.pip_peer_id = None;
            self.pip_was_open = false;
            self.textures.remove(&pip_id);
            return;
        };
        if !peer.is_streaming {
            // Sem viewport nova enquanto o peer não transmite: a janela do SO
            // fecha por falta de viewport, mas o PiP reabre sozinho quando o
            // stream voltar (comportamento intencional de "seguir" o peer).
            return;
        }

        let mut still_open = false;
        let mut close_requested = false;
        let peer_id = peer.peer_id.clone();
        let display_name = peer.display_name.clone();
        let muted = peer.muted;
        let volume = peer.volume;
        let frame_slot = Arc::clone(&peer.frame_slot);
        let cmd_tx = self.session.command_sender();
        let textures = &mut self.textures;

        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(("salinha-pip", &pip_id)),
            egui::ViewportBuilder::default()
                .with_title(format!("PiP — {display_name}"))
                .with_inner_size([480.0, 320.0])
                .with_min_inner_size([240.0, 180.0])
                .with_always_on_top()
                .with_resizable(true),
            |ui, _class| {
                still_open = true;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&display_name)
                            .size(13.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::secondary_button("Fechar")).clicked() {
                            close_requested = true;
                        }
                        let mute_label = if muted { "Desmutar" } else { "Mutar" };
                        if ui.add(theme::secondary_button(mute_label)).clicked() {
                            let _ = cmd_tx.send(SessionCommand::SetPeerAudio {
                                peer_id: peer_id.clone(),
                                muted: !muted,
                                volume,
                            });
                        }
                    });
                });
                ui.add_space(4.0);
                Self::draw_video_slot(textures, ui, &peer_id, &frame_slot);
            },
        );

        if close_requested {
            self.pip_peer_id = None;
            self.pip_was_open = false;
        } else {
            if self.pip_was_open && !still_open {
                // Usuário fechou a janela do SO: desarma o PiP.
                self.pip_peer_id = None;
            }
            self.pip_was_open = still_open;
        }
    }
    /// `revision` advances — zero `Vec<u8>` clones on the UI thread.
    /// Função associada (sem `&mut self`) para reuso também na viewport do PiP.
    fn draw_video_slot(
        textures: &mut HashMap<String, TextureSlot>,
        ui: &mut egui::Ui,
        key: &str,
        slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
    ) {
        let current_rev = textures.get(key).map(|t| t.revision).unwrap_or(0);
        if let Ok(guard) = slot.lock() {
            if let Some(frame) = guard.as_ref() {
                if frame.width > 0 && frame.height > 0 && frame.revision != current_rev {
                    let image = ColorImage::from_rgba_unmultiplied(
                        [frame.width as usize, frame.height as usize],
                        &frame.rgba,
                    );
                    match textures.get_mut(key) {
                        Some(tex_slot) => {
                            tex_slot.handle.set(image, TextureOptions::LINEAR);
                            tex_slot.revision = frame.revision;
                        }
                        None => {
                            let handle = ui.ctx().load_texture(
                                format!("video_{key}"),
                                image,
                                TextureOptions::LINEAR,
                            );
                            textures.insert(
                                key.to_owned(),
                                TextureSlot {
                                    revision: frame.revision,
                                    handle,
                                },
                            );
                        }
                    }
                }
            }
        }

        if let Some(tex_slot) = textures.get(key) {
            let tex_size = tex_slot.handle.resolution_vec2();
            let avail = ui.available_size();
            let scale =
                (avail.x / tex_size.x.max(1.0)).min(avail.y.max(80.0) / tex_size.y.max(1.0));
            let draw_size = tex_size * scale.max(0.05);
            ui.centered_and_justified(|ui| {
                ui.image((tex_slot.handle.id(), draw_size));
            });
        } else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Aguardando primeiro frame…")
                        .size(13.5)
                        .color(TEXT_MUTED),
                );
            });
        }
    }
}

impl eframe::App for SalinhaApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.prune_toast(ui.ctx());
        // Esc sai da tela cheia (sem afetar PiP ou outros controles).
        if self.window_fullscreen && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            self.exit_fullscreen(ui.ctx());
        }
        let snap = self.session.snapshot();
        self.process_pending_auto_stream(&snap);
        self.render_topbar(ui, &snap);
        self.render_update_notice(ui);
        if snap.room_code.is_some() {
            self.render_reconnect_banner(ui, &snap);
            self.render_participants_bar(ui, &snap);
            self.render_stage(ui, &snap);
        } else {
            self.render_lobby(ui, &snap);
        }
        self.render_picker(ui.ctx());
        self.render_pip_viewport(ui.ctx(), &snap);
    }
}

fn compute_grid_layout(count: usize, avail: Vec2) -> (usize, usize) {
    if count <= 1 {
        return (1, 1);
    }
    if count == 2 {
        return if avail.x >= avail.y * 1.15 {
            (2, 1)
        } else {
            (1, 2)
        };
    }
    if count <= 4 {
        return (2, 2);
    }
    if count <= 6 {
        return (3, 2);
    }
    (3, 3)
}

/// Truncates a display name to at most `max_chars` characters (counted in
/// chars, not bytes), appending an ellipsis when something was cut off.
fn truncate_for_header(name: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if name.chars().count() <= max_chars {
        return name.to_owned();
    }
    let mut out: String = name.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn format_stats_badge(stats: &InboundVideoStats) -> Option<String> {
    format_stats_badge_inner(stats, true)
}

/// Compact variant (height · fps · bitrate) for narrow tile headers; the
/// full badge (with loss/jitter) stays available in the tooltip.
fn format_stats_badge_short(stats: &InboundVideoStats) -> Option<String> {
    format_stats_badge_inner(stats, false)
}

fn format_stats_badge_inner(
    stats: &InboundVideoStats,
    include_loss_and_jitter: bool,
) -> Option<String> {
    if stats.kbps == 0 && stats.fps == 0 && stats.height == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if stats.height >= 1000 {
        parts.push("1080p".to_owned());
    } else if stats.height >= 700 {
        parts.push("720p".to_owned());
    } else if stats.height > 0 {
        parts.push(format!("{}p", stats.height));
    }
    if stats.fps > 0 {
        parts.push(format!("{} fps", stats.fps));
    }
    if stats.kbps >= 1000 {
        parts.push(format!("{:.1} Mb/s", stats.kbps as f32 / 1000.0));
    } else if stats.kbps > 0 {
        parts.push(format!("{} kb/s", stats.kbps));
    }
    if include_loss_and_jitter {
        if stats.loss_pct > 0.0 {
            parts.push(format!("{:.1}% perda", stats.loss_pct));
        }
        if stats.jitter_ms > 0 {
            parts.push(format!("{} ms jitter", stats.jitter_ms));
        }
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn format_effective_quality_badge(quality: QualityPreset, peers_total: usize) -> (String, String) {
    let encoding = compute_outbound_video_encoding(quality, peers_total);
    let (_width, height) = quality.dimensions();
    let effective_height =
        ((height as f32) / encoding.scale_resolution_down_by.max(0.01)).round() as u32;
    let label = if effective_height >= 1000 {
        "1080p".to_owned()
    } else if effective_height >= 700 {
        "720p".to_owned()
    } else {
        format!("{effective_height}p")
    };
    let mbps = encoding.max_bitrate as f32 / 1_000_000.0;
    let badge = format!(
        "{label}{} · {} Mb/s",
        encoding.max_framerate,
        format!("{mbps:.1}").replace('.', ",")
    );
    let tooltip = format!(
        "Qualidade efetiva estimada com {} participante(s): até {} Mb/s a {} fps (preset {}).",
        peers_total,
        format!("{mbps:.1}").replace('.', ","),
        encoding.max_framerate,
        quality.label()
    );
    (badge, tooltip)
}

/// Normaliza texto de busca do picker: minúsculas e sem acentos latinos comuns.
fn normalize_search_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == 'ß' {
            out.push_str("ss");
            continue;
        }
        let base = match ch {
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' | 'à' | 'á' | 'â' | 'ã' | 'ä'
            | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' | 'è' | 'é' | 'ê' | 'ë' | 'ē'
            | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
            'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' | 'ì' | 'í' | 'î' | 'ï' | 'ĩ'
            | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ŏ' | 'Ő' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö'
            | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
            'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' | 'ù' | 'ú' | 'û' | 'ü'
            | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
            'Ç' | 'Ć' | 'Č' | 'ç' | 'ć' | 'č' => 'c',
            'Ñ' | 'Ń' | 'ñ' | 'ń' => 'n',
            'Ý' | 'Ÿ' | 'ý' | 'ÿ' => 'y',
            _ => ch,
        };
        out.extend(base.to_lowercase());
    }
    out
}

fn room_participants_tooltip(local_display_name: &str, peer_names: &[String]) -> String {
    let local = if local_display_name.trim().is_empty() {
        "Você"
    } else {
        local_display_name
    };
    let mut names = Vec::with_capacity(peer_names.len() + 1);
    names.push(local);
    names.extend(peer_names.iter().map(String::as_str));
    format!("Participantes:\n{}", names.join("\n"))
}

fn find_matching_audio_pid(source_id: &str, apps: &[AppAudioSource]) -> Option<u32> {
    let hwnd_str = source_id.strip_prefix("window:")?;
    let hwnd: usize = hwnd_str.parse().ok()?;
    apps.iter()
        .find(|app| app.hwnds.contains(&hwnd))
        .map(|app| app.pid)
}

fn format_audio_app_label(app: &AppAudioSource) -> String {
    if app.has_audio {
        format!("[Ativo] {}", app.app_name)
    } else {
        app.app_name.clone()
    }
}

fn prune_toast_at(toast: &mut Option<ToastMessage>, now: Instant) -> Option<Duration> {
    if let Some(msg) = toast.as_ref() {
        if now >= msg.expires_at {
            *toast = None;
            None
        } else {
            Some(msg.expires_at - now)
        }
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_toast_at_keeps_unexpired_toast_and_returns_remaining_duration() {
        let start = Instant::now();
        let expires_at = start + TOAST_DURATION;
        let mut toast = Some(ToastMessage {
            text: "Código da sala copiado!".into(),
            expires_at,
        });

        let remaining = prune_toast_at(&mut toast, start + Duration::from_secs(1));

        assert_eq!(remaining, Some(Duration::from_secs(2)));
        assert_eq!(
            toast.as_ref().map(|t| t.text.as_str()),
            Some("Código da sala copiado!")
        );
    }

    #[test]
    fn prune_toast_at_clears_toast_at_or_after_expiration() {
        let start = Instant::now();
        let expires_at = start + TOAST_DURATION;

        let mut at_expiry = Some(ToastMessage {
            text: "Copiado".into(),
            expires_at,
        });
        assert_eq!(prune_toast_at(&mut at_expiry, expires_at), None);
        assert!(at_expiry.is_none());

        let mut after_expiry = Some(ToastMessage {
            text: "Copiado".into(),
            expires_at,
        });
        assert_eq!(
            prune_toast_at(&mut after_expiry, expires_at + Duration::from_millis(250)),
            None
        );
        assert!(after_expiry.is_none());
    }

    #[test]
    fn room_participants_tooltip_lists_local_and_remote_names() {
        let peers = vec!["Alice".to_string(), "Bruno".to_string()];
        assert_eq!(
            room_participants_tooltip("Link", &peers),
            "Participantes:\nLink\nAlice\nBruno"
        );
    }

    #[test]
    fn room_participants_tooltip_falls_back_to_voce_without_local_name() {
        assert_eq!(room_participants_tooltip("  ", &[]), "Participantes:\nVocê");
    }

    #[test]
    fn find_matching_audio_pid_matches_window_hwnd() {
        let apps = vec![
            AppAudioSource {
                pid: 4242,
                app_name: "Microsoft Edge".into(),
                binary: Some("msedge.exe".into()),
                hwnds: vec![111, 222],
                has_audio: true,
            },
            AppAudioSource {
                pid: 9999,
                app_name: "Notepad".into(),
                binary: Some("notepad.exe".into()),
                hwnds: vec![333],
                has_audio: false,
            },
        ];

        assert_eq!(find_matching_audio_pid("window:222", &apps), Some(4242));
        assert_eq!(find_matching_audio_pid("window:999", &apps), None);
        assert_eq!(find_matching_audio_pid("screen:1", &apps), None);
        assert_eq!(format_audio_app_label(&apps[0]), "[Ativo] Microsoft Edge");
        assert_eq!(format_audio_app_label(&apps[1]), "Notepad");
    }

    #[test]
    fn normalize_search_text_strips_accents_and_case() {
        assert_eq!(normalize_search_text("Vídeo ÁREA Ção"), "video area cao");
        assert_eq!(normalize_search_text("  Edge "), "  edge ");
    }

    #[test]
    fn format_stats_badge_includes_loss_and_jitter_when_present() {
        let stats = InboundVideoStats {
            kbps: 1500,
            fps: 30,
            width: 1280,
            height: 720,
            loss_pct: 2.5,
            jitter_ms: 7,
        };
        let badge = format_stats_badge(&stats).expect("badge");
        assert!(badge.contains("2.5% perda"), "badge: {badge}");
        assert!(badge.contains("7 ms jitter"), "badge: {badge}");
    }

    #[test]
    fn format_stats_badge_short_excludes_loss_and_jitter() {
        let stats = InboundVideoStats {
            kbps: 3600,
            fps: 54,
            width: 1920,
            height: 1080,
            loss_pct: 2.5,
            jitter_ms: 7,
        };
        let badge = format_stats_badge_short(&stats).expect("short badge");
        assert_eq!(badge, "1080p · 54 fps · 3.6 Mb/s");
    }

    #[test]
    fn truncate_for_header_keeps_short_names_and_truncates_by_chars() {
        assert_eq!(truncate_for_header("Peraltah", 20), "Peraltah");
        assert_eq!(truncate_for_header("Ana", 0), "");

        let truncated = truncate_for_header("12345678901234567890X", 20);
        assert_eq!(truncated, "1234567890123456789…");
        assert_eq!(truncated.chars().count(), 20);

        // Multi-byte chars are counted as chars, not bytes.
        let accented = truncate_for_header("ÁÉÍÓÚÁÉÍÓÚÁÉÍÓÚÁÉÍÓÚX", 20);
        assert_eq!(accented.chars().count(), 20);
        assert!(accented.ends_with('…'));
    }

    #[test]
    fn effective_quality_badge_uses_encoding_for_peer_count() {
        let (badge, tooltip) = format_effective_quality_badge(QualityPreset::P720F30, 1);
        assert_eq!(badge, "720p30 · 1,5 Mb/s");
        assert!(tooltip.contains("1 participante"));
    }
}
