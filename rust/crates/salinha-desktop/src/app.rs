use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Margin, RichText, Shadow, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use salinha_media::{
    list_audio_apps, list_video_sources, supports_app_audio_isolation, AppAudioSource,
    AudioCaptureMode, SourceKind, VideoSource,
};
use salinha_rtc::{InboundVideoStats, QualityPreset};

use crate::config::{load_prefs, save_prefs, UserPrefs};
use crate::session::{
    ConnectionStatus, RemotePeerView, SessionCommand, SessionController, SessionSnapshot,
    SharedVideoFrame,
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
    update_notice: Option<UpdateNotice>,
    update_install_status: Option<UpdateInstallUiStatus>,
    update_installing: bool,
    dismissed_update_version: Option<String>,
    session: SessionController,
    textures: HashMap<String, TextureSlot>,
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
        let selected_audio_pid = find_matching_audio_pid(&selected_source_id, &audio_apps);
        let audio_mode = match selected_audio_pid {
            Some(pid) => AudioCaptureMode::App(pid),
            None => AudioCaptureMode::System,
        };

        let room_input = prefs.last_room_code.clone();
        let session = SessionController::new(cc.egui_ctx.clone());
        let (update_tx, update_notice_rx) = mpsc::channel();
        let (update_install_tx, update_install_rx) = mpsc::channel();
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
            audio_mode_touched: false,
            show_local_preview: true,
            focused_peer_id: None,
            pip_peer_id: None,
            pip_was_open: false,
            window_fullscreen: false,
            toast: None,
            update_notice_rx,
            update_install_rx,
            update_install_tx,
            update_notice: None,
            update_install_status: None,
            update_installing: false,
            dismissed_update_version: None,
            session,
            textures: HashMap::new(),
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

    fn render_topbar(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        egui::Panel::top("salinha_topbar")
            .frame(
                egui::Frame::new()
                    .fill(BG_SECONDARY)
                    .stroke(Stroke::new(1.0, BORDER))
                    .inner_margin(Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Brand dot + title + version badge
                    let (dot_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(11.0), egui::Sense::hover());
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
                        theme::pill_badge(
                            ui,
                            &format!("Sala {code}"),
                            ACCENT_BG,
                            ACCENT,
                            ACCENT_TEXT,
                        );
                        if ui.add(theme::secondary_button("Copiar")).clicked() {
                            ui.ctx().copy_text(code.to_owned());
                            self.show_toast("Código da sala copiado!", ui.ctx());
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if snap.room_code.is_some() {
                            if ui.add(theme::danger_button("Sair")).clicked() {
                                self.focused_peer_id = None;
                                self.pip_peer_id = None;
                                self.pip_was_open = false;
                                self.exit_fullscreen(ui.ctx());
                                self.toast = None;
                                self.textures.clear();
                                self.session.send(SessionCommand::LeaveRoom);
                            }

                            if ui.add(theme::secondary_button("Diagnóstico")).clicked() {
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
                    });
                });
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

        while let Ok(result) = self.update_install_rx.try_recv() {
            self.update_installing = false;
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
                        ui.label("Baixando e preparando a atualização…");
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
        let sender = self.update_install_tx.clone();
        let repaint = ctx.clone();
        let spawned = thread::Builder::new()
            .name("update-install".to_owned())
            .spawn(move || {
                let result = update::download_and_schedule_update(&notice).map(|()| notice.version);
                let _ = sender.send(result);
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.update_installing = false;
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
                    let top_pad = ((ui.available_height() - 470.0) * 0.38).max(28.0);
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

                            theme::field_label(ui, "Seu nome");
                            ui.add_space(4.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.prefs.display_name)
                                    .hint_text("Como você quer aparecer na sala (opcional)")
                                    .margin(Margin::symmetric(12, 9))
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(14.0);

                            theme::field_label(ui, "Código da sala");
                            ui.add_space(4.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.room_input)
                                    .hint_text("Ex: ABC123 (para entrar em sala existente)")
                                    .margin(Margin::symmetric(12, 9))
                                    .desired_width(f32::INFINITY),
                            );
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
                            ui.add_space(18.0);

                            let busy = matches!(snap.connection, ConnectionStatus::Connecting);
                            ui.columns(2, |cols| {
                                let create_btn = theme::primary_button("Criar nova sala")
                                    .min_size(Vec2::new(cols[0].available_width(), 38.0));
                                if cols[0].add_enabled(!busy, create_btn).clicked() {
                                    self.persist_prefs();
                                    self.session.send(SessionCommand::JoinOrCreate {
                                        signaling_url: self.prefs.signaling_url.trim().to_owned(),
                                        room_code: None,
                                        display_name: self.prefs.display_name.clone(),
                                        password: Some(self.password_input.clone()),
                                    });
                                }

                                let can_join = !busy && !self.room_input.trim().is_empty();
                                let join_btn = theme::secondary_button("Entrar na sala")
                                    .min_size(Vec2::new(cols[1].available_width(), 38.0));
                                if cols[1].add_enabled(can_join, join_btn).clicked() {
                                    self.persist_prefs();
                                    self.session.send(SessionCommand::JoinOrCreate {
                                        signaling_url: self.prefs.signaling_url.trim().to_owned(),
                                        room_code: Some(self.room_input.clone()),
                                        display_name: self.prefs.display_name.clone(),
                                        password: Some(self.password_input.clone()),
                                    });
                                }
                            });

                            ui.add_space(12.0);
                            egui::CollapsingHeader::new(
                                RichText::new("Servidor de sinalização")
                                    .size(12.5)
                                    .color(TEXT_MUTED),
                            )
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.prefs.signaling_url)
                                        .margin(Margin::symmetric(10, 7))
                                        .desired_width(f32::INFINITY),
                                );
                            });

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

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
                                self.session.send(SessionCommand::StartStream {
                                    source_id: self.selected_source_id.clone(),
                                    quality: self.prefs.quality,
                                    audio_mode: self.audio_mode,
                                });
                            }
                        }
                    });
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
                let total_tiles = streaming_peers.len() + usize::from(show_preview);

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
                    streaming_peers.iter().map(|p| TileKind::Remote(p)).collect();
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
                                        );
                                    }
                                },
                            );
                        }
                    });
                }
            });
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

                // Tile header bar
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
                        ui.horizontal(|ui| {
                            theme::pill_badge(ui, "AO VIVO", DANGER_BG, DANGER, DANGER_TEXT);
                            ui.label(
                                RichText::new(&peer.display_name)
                                    .size(14.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            if let Some(badge) = format_stats_badge(&peer.stats) {
                                theme::pill_badge(ui, &badge, BG_TERTIARY, BORDER, TEXT_SECONDARY);
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let hide_label =
                                        if peer.hidden { "Mostrar" } else { "Ocultar" };
                                    if ui.add(theme::secondary_button(hide_label)).clicked() {
                                        self.session.send(SessionCommand::SetPeerHidden {
                                            peer_id: peer.peer_id.clone(),
                                            hidden: !peer.hidden,
                                        });
                                    }

                                    let focus_label = if is_focused { "Grade" } else { "Focar" };
                                    if ui.add(theme::secondary_button(focus_label)).clicked() {
                                        self.focused_peer_id = if is_focused {
                                            None
                                        } else {
                                            Some(peer.peer_id.clone())
                                        };
                                    }

                                    let fs_label = if self.window_fullscreen
                                        && self.focused_peer_id.as_deref()
                                            == Some(peer.peer_id.as_str())
                                    {
                                        "Sair da tela cheia"
                                    } else {
                                        "Tela cheia"
                                    };
                                    if ui.add(theme::secondary_button(fs_label)).clicked() {
                                        self.toggle_fullscreen_for_peer(&peer.peer_id, ui.ctx());
                                    }

                                    let pip_label = if self.pip_peer_id.as_deref()
                                        == Some(peer.peer_id.as_str())
                                    {
                                        "Fechar PiP"
                                    } else {
                                        "PiP"
                                    };
                                    if ui.add(theme::secondary_button(pip_label)).clicked() {
                                        if self.pip_peer_id.as_deref()
                                            == Some(peer.peer_id.as_str())
                                        {
                                            self.pip_peer_id = None;
                                        } else {
                                            self.pip_peer_id = Some(peer.peer_id.clone());
                                        }
                                    }

                                    let mute_label = if peer.muted { "Desmutar" } else { "Mutar" };
                                    if ui.add(theme::secondary_button(mute_label)).clicked() {
                                        self.session.send(SessionCommand::SetPeerAudio {
                                            peer_id: peer.peer_id.clone(),
                                            muted: !peer.muted,
                                            volume: peer.volume,
                                        });
                                    }

                                    let mut vol = peer.volume.clamp(0.0, 1.0);
                                    let slider = egui::Slider::new(&mut vol, 0.0..=1.0)
                                        .step_by(0.05)
                                        .show_value(false);
                                    if ui.add(slider).changed() {
                                        self.session.send(SessionCommand::SetPeerAudio {
                                            peer_id: peer.peer_id.clone(),
                                            muted: peer.muted,
                                            volume: vol,
                                        });
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "{}%",
                                            (peer.volume.clamp(0.0, 1.0) * 100.0).round() as u32
                                        ))
                                        .size(12.0)
                                        .color(TEXT_MUTED),
                                    );
                                },
                            );
                        });
                    });

                // Video canvas
                if peer.hidden {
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
                        ui.horizontal(|ui| {
                            theme::pill_badge(ui, "VOCÊ", ACCENT_BG, ACCENT, ACCENT_TEXT);
                            ui.label(
                                RichText::new("Sua transmissão (preview local)")
                                    .size(14.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                        });
                    });

                Self::draw_video_slot(&mut self.textures, ui, "__local_preview__", slot);
            });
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
        self.render_topbar(ui, &snap);
        self.render_update_notice(ui);
        if snap.room_code.is_some() {
            self.render_stage(ui, &snap);
        } else {
            self.render_lobby(ui, &snap);
        }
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

fn format_stats_badge(stats: &InboundVideoStats) -> Option<String> {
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
    (!parts.is_empty()).then(|| parts.join(" · "))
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
}
