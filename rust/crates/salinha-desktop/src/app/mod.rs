use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, ColorImage, Margin, RichText, Stroke, TextureHandle, TextureOptions, Vec2,
};
use salinha_media::{
    list_audio_apps, list_video_sources, supports_app_audio_isolation, supports_system_audio,
    AppAudioSource, AudioCaptureMode, SourceKind, SourceThumbnail, VideoSource,
};
use salinha_rtc::QualityPreset;

use crate::config::{load_prefs, save_prefs, UserPrefs};
use crate::session::{
    ConnectionStatus, PeerRtcState, SessionCommand, SessionController, SessionSnapshot,
    SharedVideoFrame, PREVIEW_MODE_FULL, PREVIEW_MODE_LOW, PREVIEW_MODE_OFF,
};
use crate::theme::{
    self, ACCENT, ACCENT_BG, ACCENT_TEXT, BG_SECONDARY, BG_TERTIARY, BORDER, DANGER, DANGER_BG,
    DANGER_TEXT, SUCCESS, SUCCESS_BG, SUCCESS_TEXT, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
    WARNING_BG, WARNING_TEXT,
};
use crate::update::{self, UpdateNotice};

mod lobby;
mod pip;
mod room;
mod source_picker;
mod tiles;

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
    /// Modo de produção do preview local publicado pela UI (ver
    /// `PREVIEW_MODE_*`); lido pela thread de captura/encode.
    preview_mode: Arc<AtomicU32>,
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
    capture_catalog_loaded: bool,
}

impl SalinhaApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply_salinha_theme(&cc.egui_ctx);

        let prefs = load_prefs();
        salinha_media::set_hw_accel_disabled(prefs.disable_hw_accel);
        let selected_source_id = prefs
            .last_capture
            .as_ref()
            .map(|c| c.source_id.clone())
            .unwrap_or_default();
        let audio_apps = Vec::new();
        let matched_audio_pid = find_matching_audio_pid(&selected_source_id, &audio_apps);
        let default_audio_mode = match matched_audio_pid {
            Some(pid) => AudioCaptureMode::App(pid),
            None if supports_system_audio() => AudioCaptureMode::System,
            None => AudioCaptureMode::None,
        };
        let audio_mode = prefs
            .audio_mode
            .filter(|mode| match mode {
                AudioCaptureMode::App(0) => false,
                AudioCaptureMode::App(_) => supports_app_audio_isolation(),
                AudioCaptureMode::System => supports_system_audio(),
                AudioCaptureMode::None => true,
            })
            .unwrap_or(default_audio_mode);
        let selected_audio_pid = match audio_mode {
            AudioCaptureMode::App(pid) => Some(pid),
            _ => matched_audio_pid,
        };
        let audio_mode_touched = prefs.audio_mode.is_some();
        let picker_quality = prefs.quality;

        let room_input = prefs.last_room_code.clone();
        let preview_mode = Arc::new(AtomicU32::new(PREVIEW_MODE_FULL));
        let session = SessionController::new(cc.egui_ctx.clone(), Arc::clone(&preview_mode));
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
            sources: Vec::new(),
            selected_source_id,
            audio_apps,
            selected_audio_pid,
            audio_mode,
            audio_mode_touched,
            show_local_preview: true,
            preview_mode,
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
            capture_catalog_loaded: false,
        }
    }

    pub(super) fn ensure_capture_catalog(&mut self) {
        if self.capture_catalog_loaded {
            return;
        }
        self.refresh_sources();
        self.capture_catalog_loaded = true;
        self.sync_audio_to_selected_source();
    }

    fn sync_audio_to_selected_source(&mut self) {
        if !self.audio_mode_touched && supports_app_audio_isolation() {
            if let Some(pid) = find_matching_audio_pid(&self.selected_source_id, &self.audio_apps) {
                self.selected_audio_pid = Some(pid);
                self.audio_mode = AudioCaptureMode::App(pid);
            } else if supports_system_audio()
                && self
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
                        self.copy_diagnostics(ui.ctx(), snap);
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
                        // Conta transmissões em negociação (declaredas, sem
                        // conexão ainda), não participantes apenas assistindo.
                        let connecting_count = snap
                            .peers
                            .iter()
                            .filter(|p| p.is_streaming && p.rtc_state == PeerRtcState::Connecting)
                            .count();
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
                    } else if notice.can_auto_install()
                        && ui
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

    pub(super) fn copy_diagnostics(&mut self, ctx: &egui::Context, snap: &SessionSnapshot) {
        let report = snap
            .diagnostics
            .lock()
            .map(|d| {
                d.format_report(
                    &self.prefs.signaling_url,
                    snap.room_code.as_deref(),
                    snap.local_peer_id.as_deref(),
                    snap.quality,
                    snap.peers.len() + 1,
                )
            })
            .unwrap_or_default();
        ctx.copy_text(report);
        self.show_toast("Diagnóstico copiado!", ctx);
    }

    /// `revision` advances — o frame sai do slot com `take()` (O(1)) em vez
    /// de clonar o `Vec<Color32>` inteiro sob o mutex a cada repaint: quem
    /// produz (decode/preview) não fica bloqueado atrás da cópia na UI, e a
    /// textura já criada continua sendo desenhada nos repaints seguintes.
    /// Função associada (sem `&mut self`) para reuso também na viewport do PiP.
    fn draw_video_slot(
        textures: &mut HashMap<String, TextureSlot>,
        ui: &mut egui::Ui,
        key: &str,
        slot: &Arc<Mutex<Option<SharedVideoFrame>>>,
    ) {
        let current_rev = textures.get(key).map(|t| t.revision).unwrap_or(0);
        let taken = match slot.lock() {
            Ok(mut guard) => {
                let ready = guard.as_ref().is_some_and(|frame| {
                    frame.width > 0
                        && frame.height > 0
                        && frame.pixels.len() == (frame.width as usize) * (frame.height as usize)
                        && frame.revision != current_rev
                });
                if ready {
                    guard.take()
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        let pending_image = taken.map(|frame| {
            (
                frame.revision,
                ColorImage::new([frame.width as usize, frame.height as usize], frame.pixels),
            )
        });
        if let Some((revision, image)) = pending_image {
            match textures.get_mut(key) {
                Some(tex_slot) => {
                    tex_slot.handle.set(image, TextureOptions::LINEAR);
                    tex_slot.revision = revision;
                }
                None => {
                    let handle = ui.ctx().load_texture(
                        format!("video_{key}"),
                        image,
                        TextureOptions::LINEAR,
                    );
                    textures.insert(key.to_owned(), TextureSlot { revision, handle });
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
        // Publica o ritmo do preview local: janela minimizada/preview
        // desligado zera a conversão; em foco produz em tempo real; só
        // visível mas desfocada (ex.: jogo no outro monitor) reduz.
        let (focused, minimized, occluded) = ui.ctx().input(|i| {
            let viewport = i.viewport();
            (viewport.focused, viewport.minimized, viewport.occluded)
        });
        self.preview_mode.store(
            local_preview_mode(self.show_local_preview, focused, minimized, occluded),
            Ordering::Relaxed,
        );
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

/// Modo de produção do preview local conforme a preferência do usuário e a
/// visibilidade/foco da janela principal. `None` (plataforma sem a
/// informação) é tratado como visível e em foco, como antes desta otimização.
fn local_preview_mode(
    show_preview: bool,
    focused: Option<bool>,
    minimized: Option<bool>,
    occluded: Option<bool>,
) -> u32 {
    if !show_preview || minimized == Some(true) {
        PREVIEW_MODE_OFF
    } else if focused.unwrap_or(true) && occluded != Some(true) {
        PREVIEW_MODE_FULL
    } else {
        PREVIEW_MODE_LOW
    }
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
    use salinha_rtc::InboundVideoStats;

    use super::source_picker::normalize_search_text;
    use super::tiles::{
        format_effective_quality_badge, format_stats_badge, format_stats_badge_short,
        truncate_for_header,
    };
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
    fn local_preview_mode_gates_on_visibility_and_preference() {
        // Preferência desligada ou janela minimizada: nada de preview.
        assert_eq!(
            local_preview_mode(false, Some(true), Some(false), Some(false)),
            PREVIEW_MODE_OFF
        );
        assert_eq!(
            local_preview_mode(true, Some(true), Some(true), Some(false)),
            PREVIEW_MODE_OFF
        );
        // Em foco e visível (ou informação indisponível): tempo real.
        assert_eq!(
            local_preview_mode(true, Some(true), Some(false), Some(false)),
            PREVIEW_MODE_FULL
        );
        assert_eq!(
            local_preview_mode(true, None, None, None),
            PREVIEW_MODE_FULL
        );
        // Desfocada (jogo em foco) ou ocluída: reduzido, não desligado.
        assert_eq!(
            local_preview_mode(true, Some(false), Some(false), Some(false)),
            PREVIEW_MODE_LOW
        );
        assert_eq!(
            local_preview_mode(true, Some(true), Some(false), Some(true)),
            PREVIEW_MODE_LOW
        );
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
