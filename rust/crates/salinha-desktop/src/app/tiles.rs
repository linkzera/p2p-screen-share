use std::sync::{Arc, Mutex};

use eframe::egui::{self, CornerRadius, Margin, RichText, Vec2};
use salinha_rtc::{compute_outbound_video_encoding, InboundVideoStats, QualityPreset};

use crate::session::{
    PeerRtcState, RemotePeerView, SessionCommand, SessionSnapshot, SharedVideoFrame,
};
use crate::theme::{
    self, ACCENT, ACCENT_BG, ACCENT_TEXT, BG_SECONDARY, BG_TERTIARY, BG_VIDEO, BORDER, DANGER,
    DANGER_BG, DANGER_TEXT, SUCCESS, SUCCESS_BG, SUCCESS_TEXT, TEXT_MUTED, TEXT_PRIMARY,
    TEXT_SECONDARY, WARNING_BG, WARNING_TEXT,
};

use super::SalinhaApp;

impl SalinhaApp {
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
                let vol_color = if peer.muted {
                    TEXT_MUTED.gamma_multiply(0.55)
                } else {
                    TEXT_MUTED
                };
                ui.label(
                    RichText::new(format!(
                        "{}%",
                        (peer.volume.clamp(0.0, 1.0) * 100.0).round() as u32
                    ))
                    .size(12.0)
                    .color(vol_color),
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

    pub(super) fn render_remote_tile(
        &mut self,
        ui: &mut egui::Ui,
        peer: &RemotePeerView,
        is_focused: bool,
    ) {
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
                let compact_header = avail.x < 1080.0;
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
                                let info_max_w = (avail.x - 540.0).max(160.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(info_max_w, 32.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_clip_rect(ui.max_rect());
                                        Self::render_peer_header_info(ui, peer, false);
                                    },
                                );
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

    pub(super) fn render_local_preview_tile(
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
}

/// Truncates a display name to at most `max_chars` characters (counted in
/// chars, not bytes), appending an ellipsis when something was cut off.
pub(super) fn truncate_for_header(name: &str, max_chars: usize) -> String {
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

pub(super) fn format_stats_badge(stats: &InboundVideoStats) -> Option<String> {
    format_stats_badge_inner(stats, true)
}

/// Compact variant (height · fps · bitrate) for narrow tile headers; the
/// full badge (with loss/jitter) stays available in the tooltip.
pub(super) fn format_stats_badge_short(stats: &InboundVideoStats) -> Option<String> {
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

pub(super) fn format_effective_quality_badge(
    quality: QualityPreset,
    peers_total: usize,
) -> (String, String) {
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
