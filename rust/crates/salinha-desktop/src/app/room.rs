use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke, Vec2};
use salinha_media::{
    supports_app_audio_isolation, supports_system_audio, AudioCaptureMode, SourceKind,
};
use salinha_rtc::QualityPreset;

use crate::config::resolve_retransmit_source;
use crate::session::{ConnectionStatus, RemotePeerView, SessionCommand, SessionSnapshot};
use crate::theme::{
    self, ACCENT_TEXT, BG_PRIMARY, BG_SECONDARY, BG_TERTIARY, BORDER, DANGER_BG, DANGER_TEXT,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WARNING_BG, WARNING_TEXT,
};

use super::{find_matching_audio_pid, format_audio_app_label, PickerIntent, SalinhaApp};

impl SalinhaApp {
    pub(super) fn render_reconnect_banner(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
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

    pub(super) fn render_participants_bar(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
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
                        "assistindo"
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
                            ("assistindo", BG_TERTIARY, TEXT_SECONDARY)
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
                            let hiding = !peer.hidden;
                            if hiding {
                                self.clear_peer_view_overlays(&peer.peer_id, ui.ctx());
                            }
                            self.session.send(SessionCommand::SetPeerHidden {
                                peer_id: peer.peer_id.clone(),
                                hidden: hiding,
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

    /// Faixa compacta para transmissões ocultas: não ocupam tiles na grade.
    fn render_hidden_streams_strip(&mut self, ui: &mut egui::Ui, hidden_peers: &[&RemotePeerView]) {
        if hidden_peers.is_empty() {
            return;
        }
        egui::Frame::new()
            .fill(BG_SECONDARY)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Ocultas ({}) — clique para mostrar",
                            hidden_peers.len()
                        ))
                        .size(12.5)
                        .color(TEXT_MUTED),
                    );
                    for peer in hidden_peers {
                        let btn = egui::Button::new(
                            RichText::new(format!("{} • oculta", peer.display_name))
                                .size(12.5)
                                .strong()
                                .color(TEXT_SECONDARY),
                        )
                        .fill(BG_TERTIARY)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(CornerRadius::same(255));
                        if ui.add(btn).clicked() {
                            self.session.send(SessionCommand::SetPeerHidden {
                                peer_id: peer.peer_id.clone(),
                                hidden: false,
                            });
                        }
                    }
                });
            });
    }

    pub(super) fn render_stage(&mut self, ui: &mut egui::Ui, snap: &SessionSnapshot) {
        self.ensure_capture_catalog();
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
                            if supports_system_audio() {
                                ui.selectable_value(
                                    &mut self.audio_mode,
                                    AudioCaptureMode::System,
                                    "Sistema",
                                );
                            } else {
                                ui.add_enabled(false, egui::Button::new("Sistema"))
                                    .on_hover_text(
                                        "A captura de áudio do sistema não é suportada nesta plataforma.",
                                    );
                            }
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
                    let dock_wide = ui.available_width() >= 1460.0;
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
                            let start_resp = ui
                                .add_enabled(
                                    can_start,
                                    theme::success_button("Transmitir")
                                        .min_size(Vec2::new(108.0, 32.0)),
                                )
                                .on_disabled_hover_text(if self.selected_source_id.is_empty() {
                                    "Selecione uma tela ou janela para transmitir."
                                } else {
                                    "Selecione um aplicativo ativo para o áudio isolado."
                                });
                            if start_resp.clicked() {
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
                                    let short_name =
                                        super::tiles::truncate_for_header(&source.name, 20);
                                    let label = format!("De novo: {short_name}");
                                    if ui
                                        .add(theme::secondary_button(&label))
                                        .on_hover_text(format!(
                                            "Transmitir de novo: {}",
                                            source.name
                                        ))
                                        .clicked()
                                    {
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
                }
                if let Some(toast) = &self.toast {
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
                let visible_streaming_peers: Vec<&RemotePeerView> = streaming_peers
                    .iter()
                    .copied()
                    .filter(|p| !p.hidden)
                    .collect();
                let hidden_streaming_peers: Vec<&RemotePeerView> = streaming_peers
                    .iter()
                    .copied()
                    .filter(|p| p.hidden)
                    .collect();

                if let Some(focused_id) = self.focused_peer_id.clone() {
                    if let Some(peer) = visible_streaming_peers
                        .iter()
                        .find(|p| p.peer_id == focused_id)
                    {
                        let size = ui.available_size();
                        ui.allocate_ui(size, |ui| {
                            self.render_remote_tile(ui, peer, true);
                        });
                        return;
                    }
                    self.focused_peer_id = None;
                }

                if !hidden_streaming_peers.is_empty() {
                    self.render_hidden_streams_strip(ui, &hidden_streaming_peers);
                    ui.add_space(8.0);
                }

                let show_preview = snap.is_streaming && self.show_local_preview;
                // A grade mostra apenas transmissões ativas: quem está apenas
                // assistindo fica só na barra de participantes, sem um card
                // "conectando" que não corresponde a nenhuma transmissão.
                let total_tiles = visible_streaming_peers.len() + usize::from(show_preview);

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
                let mut tiles: Vec<TileKind<'_>> = visible_streaming_peers
                    .iter()
                    .copied()
                    .map(TileKind::Remote)
                    .collect();
                if show_preview {
                    tiles.push(TileKind::LocalPreview);
                }

                ui.spacing_mut().item_spacing = Vec2::splat(gap);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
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
            });
    }
}

#[cfg(test)]
pub(crate) fn streaming_peers_for_grid<'a>(
    peers: &'a [RemotePeerView],
    show_local_preview: bool,
) -> (Vec<&'a RemotePeerView>, usize) {
    let visible: Vec<&RemotePeerView> = peers
        .iter()
        .filter(|p| p.is_streaming && !p.hidden)
        .collect();
    let total = visible.len() + usize::from(show_local_preview);
    (visible, total)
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

#[cfg(test)]
mod grid_tests {
    use std::sync::{Arc, Mutex};

    use salinha_rtc::InboundVideoStats;

    use super::*;
    use crate::session::PeerRtcState;

    fn test_peer(id: &str, streaming: bool, hidden: bool) -> RemotePeerView {
        RemotePeerView {
            peer_id: id.into(),
            display_name: id.into(),
            is_streaming: streaming,
            hidden,
            muted: false,
            volume: 1.0,
            rtc_state: PeerRtcState::Connected,
            stats: InboundVideoStats::default(),
            frame_slot: Arc::new(Mutex::new(None)),
        }
    }

    #[test]
    fn grid_excludes_hidden_streaming_peers() {
        let peers = vec![
            test_peer("a", true, false),
            test_peer("b", true, true),
            test_peer("c", false, false),
        ];
        let (visible, total) = streaming_peers_for_grid(&peers, false);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].peer_id, "a");
        assert_eq!(total, 1);
    }

    #[test]
    fn hiding_streams_reduces_grid_tile_count() {
        let peers = vec![
            test_peer("a", true, false),
            test_peer("b", true, false),
            test_peer("c", true, true),
        ];
        let (_, total_visible) = streaming_peers_for_grid(&peers, false);
        let (_, total_with_local) = streaming_peers_for_grid(&peers, true);
        assert_eq!(total_visible, 2);
        assert_eq!(total_with_local, 3);
        assert_eq!(
            compute_grid_layout(total_visible, Vec2::new(900.0, 600.0)),
            (2, 1)
        );
        assert_eq!(compute_grid_layout(3, Vec2::new(900.0, 600.0)), (2, 2));
    }
}
