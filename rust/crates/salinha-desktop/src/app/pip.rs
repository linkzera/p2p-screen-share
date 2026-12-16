use std::sync::Arc;

use eframe::egui;

use crate::session::{SessionCommand, SessionSnapshot};

use super::SalinhaApp;

impl SalinhaApp {
    pub(super) fn toggle_fullscreen_for_peer(&mut self, peer_id: &str, ctx: &egui::Context) {
        let active = self.window_fullscreen && self.focused_peer_id.as_deref() == Some(peer_id);
        if active {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            self.window_fullscreen = false;
            self.focused_peer_id = None;
        } else {
            self.focused_peer_id = Some(peer_id.to_owned());
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
            self.window_fullscreen = true;
        }
    }

    pub(super) fn exit_fullscreen(&mut self, ctx: &egui::Context) {
        if self.window_fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            self.window_fullscreen = false;
            self.focused_peer_id = None;
        }
    }

    /// Mini-janela flutuante (PiP) sempre no topo com o stream do peer.
    /// Equivalente nativo do PiP do browser: viewport secundária `always_on_top`.
    /// Sem moldura: janela sem decorações, sem sombra e sem barra interna;
    /// mover = arrastar o vídeo, mutar/fechar = botão direito ou o tile.
    pub(super) fn render_pip_viewport(&mut self, ctx: &egui::Context, snap: &SessionSnapshot) {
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
                .with_resizable(true)
                // Sem barra de título/bordas do SO e sem sombra: só o vídeo.
                .with_decorations(false)
                .with_has_shadow(false),
            |ui, _class| {
                still_open = true;
                // Arrastar em qualquer ponto do vídeo move a janela (não há
                // mais barra de título).
                let drag = ui.interact(
                    ui.max_rect(),
                    ui.id().with("salinha-pip-drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag.drag_started() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                // Botão direito abre um menu com as ações que ficavam na barra.
                drag.context_menu(|ui| {
                    let mute_label = if muted { "Desmutar" } else { "Mutar" };
                    if ui.button(mute_label).clicked() {
                        let _ = cmd_tx.send(SessionCommand::SetPeerAudio {
                            peer_id: peer_id.clone(),
                            muted: !muted,
                            volume,
                        });
                        ui.close();
                    }
                    if ui.button("Fechar PiP").clicked() {
                        close_requested = true;
                        ui.close();
                    }
                });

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
}

