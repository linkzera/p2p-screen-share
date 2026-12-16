use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Shadow, Stroke, Vec2};
use salinha_protocol::{
    is_valid_room_code, normalize_room_code, MAX_ROOM_PASSWORD_LENGTH, MIN_ROOM_PASSWORD_LENGTH,
};

use crate::config::{
    add_to_history, is_local_ws_host, parse_signaling_url, MAX_ROOM_HISTORY, MAX_SIGNALING_HISTORY,
};
use crate::session::{ConnectionStatus, SessionCommand, SessionSnapshot};
use crate::theme::{
    self, ACCENT_TEXT, BG_PRIMARY, BG_SECONDARY, BORDER, DANGER, DANGER_BG, DANGER_TEXT,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WARNING_TEXT,
};

use super::{PickerIntent, SalinhaApp};

impl SalinhaApp {
    pub(super) fn record_entry_histories(&mut self, join_room_code: Option<&str>) {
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

    pub(super) fn render_lobby(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        self.ensure_capture_catalog();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG_PRIMARY))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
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
                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                ui.set_width(ui.available_width());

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
                                self.lobby_focus_target = Some("room_code");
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
                            if room_resp.lost_focus()
                                && ui.ctx().input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                if can_join {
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
                                } else {
                                    self.lobby_focus_target = Some("password");
                                }
                            }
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
                            let pass_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.password_input)
                                    .password(true)
                                    .hint_text("Mín. 4 caracteres se desejar proteger")
                                    .margin(Margin::symmetric(12, 9))
                                    .desired_width(f32::INFINITY),
                            );
                            if self.lobby_focus_target == Some("password") {
                                pass_resp.request_focus();
                                self.lobby_focus_target = None;
                            }
                            if pass_resp.lost_focus()
                                && ui.ctx().input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                if can_join {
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
                                } else if can_create {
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
                            }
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
                                let create_btn = (if room_blank {
                                    theme::primary_button("Criar Vazia")
                                } else {
                                    theme::secondary_button("Criar Vazia")
                                })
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

                                let join_btn = (if room_blank {
                                    theme::secondary_button("Entrar")
                                } else {
                                    theme::primary_button("Entrar")
                                })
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
                                let create_stream_btn = (if room_blank {
                                    theme::success_button("Criar e Transmitir")
                                } else {
                                    theme::secondary_button("Criar e Transmitir")
                                })
                                .min_size(Vec2::new(cols[0].available_width(), 38.0));
                                if cols[0]
                                    .add_enabled(can_create, create_stream_btn)
                                    .clicked()
                                {
                                    self.record_entry_histories(None);
                                    self.persist_prefs();
                                    self.open_picker(PickerIntent::CreateAndStream);
                                }

                                let join_stream_btn = (if room_blank {
                                    theme::secondary_button("Entrar e Transmitir")
                                } else {
                                    theme::success_button("Entrar e Transmitir")
                                })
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
                                ui.add_space(8.0);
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
                                    salinha_media::set_hw_accel_disabled(
                                        self.prefs.disable_hw_accel,
                                    );
                                    self.persist_prefs();
                                }
                            }

                            if !self.show_lobby_server && url_invalid {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(
                                        "URL de sinalização inválida. Abra \"Servidor de sinalização\" para corrigir.",
                                    )
                                    .size(12.0)
                                    .color(DANGER_TEXT),
                                );
                            }

                            ui.add_space(12.0);
                            if ui
                                .add(theme::secondary_button("Copiar diagnóstico"))
                                .clicked()
                            {
                                self.copy_diagnostics(ui.ctx(), snap);
                            }

                            if let Some(toast) = &self.toast {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(&toast.text)
                                        .size(12.5)
                                        .color(ACCENT_TEXT),
                                );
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
                });
            });
    }
}
