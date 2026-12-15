use std::sync::mpsc;
use std::time::Duration;

use eframe::egui::{
    self, ColorImage, CornerRadius, Margin, RichText, Stroke, TextureOptions, Vec2,
};
use salinha_media::{
    spawn_thumbnail_workers, supports_app_audio_isolation, supports_system_audio, AudioCaptureMode,
    SourceKind, VideoSource,
};
use salinha_rtc::QualityPreset;

use crate::config::LastCapture;
use crate::session::SessionCommand;
use crate::theme::{
    self, ACCENT, BG_TERTIARY, BG_VIDEO, BORDER, DANGER_TEXT, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY,
};

use super::{
    find_matching_audio_pid, format_audio_app_label, PendingAutoStream, PickerIntent, PickerTab,
    SalinhaApp,
};

impl SalinhaApp {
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

    pub(super) fn open_picker(&mut self, intent: PickerIntent) {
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

    pub(super) fn close_picker(&mut self) {
        self.show_picker = false;
        self.thumb_rx = None;
    }

    pub(super) fn remember_capture(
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
            AudioCaptureMode::System if !supports_system_audio() => {
                Some("A captura de áudio do sistema não é suportada nesta plataforma.".to_owned())
            }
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

    pub(super) fn render_picker(&mut self, ctx: &egui::Context) {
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

        let filtered = self.picker_filtered_sources();
        if !ctx.egui_wants_keyboard_input() && !filtered.is_empty() {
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
                let current_idx = self
                    .picker_selected_id
                    .as_ref()
                    .and_then(|id| filtered.iter().position(|s| &s.id == id))
                    .unwrap_or(0);
                let new_idx =
                    (current_idx as i32 + delta).clamp(0, filtered.len() as i32 - 1) as usize;
                self.picker_selected_id = Some(filtered[new_idx].id.clone());
            }
        }
        if self.picker_selected_id != previous_selected {
            self.sync_picker_audio_to_selected_source();
        }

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
        let mut should_confirm = !ctx.egui_wants_keyboard_input()
            && self.picker_selected_id.is_some()
            && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let mut should_cancel = false;

        let max_h = (ctx.content_rect().height() - 40.0).max(320.0);
        egui::Window::new("Escolher fonte para transmitir")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(true)
            .default_width(760.0)
            .max_height(max_h)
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
                    if supports_system_audio() {
                        ui.radio_value(
                            &mut self.picker_audio_mode,
                            AudioCaptureMode::System,
                            "Sistema",
                        );
                    } else {
                        ui.add_enabled(false, egui::RadioButton::new(false, "Sistema"))
                            .on_hover_text(
                                "A captura de áudio do sistema não é suportada nesta plataforma.",
                            );
                    }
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
                if ui
                    .checkbox(
                        &mut self.prefs.disable_hw_accel,
                        "Desativar aceleração de hardware (CPU / compatibilidade)",
                    )
                    .on_hover_text(
                        "Usa codificação/decodificação por software (OpenH264). Recomendado para GPUs antigas ou instáveis.",
                    )
                    .changed()
                {
                    salinha_media::set_hw_accel_disabled(self.prefs.disable_hw_accel);
                    self.persist_prefs();
                }
                ui.add_space(6.0);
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
}

/// Normaliza texto de busca do picker: minúsculas e sem acentos latinos comuns.
pub(super) fn normalize_search_text(text: &str) -> String {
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
