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

    pub(super) fn clear_peer_view_overlays(&mut self, peer_id: &str, ctx: &egui::Context) {
        if self.focused_peer_id.as_deref() == Some(peer_id) {
            self.focused_peer_id = None;
            if self.window_fullscreen {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                self.window_fullscreen = false;
            }
        }
        if self.pip_peer_id.as_deref() == Some(peer_id) {
            self.pip_peer_id = None;
            self.pip_was_open = false;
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
        if !peer.is_streaming || peer.hidden {
            // Sem viewport nova enquanto o peer não transmite ou está oculto.
            if peer.hidden {
                self.pip_peer_id = None;
                self.pip_was_open = false;
            }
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
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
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

                // Sem moldura do SO não há borda para redimensionar: faixas
                // finas nas bordas e cantos iniciam o resize nativo.
                pip_resize_handles(ui);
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

/// Faixas invisíveis nas bordas/cantos da PiP sem moldura que mostram o cursor
/// de resize e repassam o arraste para o SO (`BeginResize`).
fn pip_resize_handles(ui: &egui::Ui) {
    use egui::{pos2, CursorIcon, Rect, ResizeDirection, Sense, ViewportCommand};

    const EDGE: f32 = 6.0;
    const CORNER: f32 = 14.0;

    let r = ui.ctx().viewport_rect();
    let (l, t, rr, b) = (r.left(), r.top(), r.right(), r.bottom());
    let handles = [
        (
            Rect::from_min_max(pos2(l, t), pos2(l + CORNER, t + CORNER)),
            ResizeDirection::NorthWest,
            CursorIcon::ResizeNorthWest,
        ),
        (
            Rect::from_min_max(pos2(rr - CORNER, t), pos2(rr, t + CORNER)),
            ResizeDirection::NorthEast,
            CursorIcon::ResizeNorthEast,
        ),
        (
            Rect::from_min_max(pos2(l, b - CORNER), pos2(l + CORNER, b)),
            ResizeDirection::SouthWest,
            CursorIcon::ResizeSouthWest,
        ),
        (
            Rect::from_min_max(pos2(rr - CORNER, b - CORNER), pos2(rr, b)),
            ResizeDirection::SouthEast,
            CursorIcon::ResizeSouthEast,
        ),
        (
            Rect::from_min_max(pos2(l + CORNER, t), pos2(rr - CORNER, t + EDGE)),
            ResizeDirection::North,
            CursorIcon::ResizeNorth,
        ),
        (
            Rect::from_min_max(pos2(l + CORNER, b - EDGE), pos2(rr - CORNER, b)),
            ResizeDirection::South,
            CursorIcon::ResizeSouth,
        ),
        (
            Rect::from_min_max(pos2(l, t + CORNER), pos2(l + EDGE, b - CORNER)),
            ResizeDirection::West,
            CursorIcon::ResizeWest,
        ),
        (
            Rect::from_min_max(pos2(rr - EDGE, t + CORNER), pos2(rr, b - CORNER)),
            ResizeDirection::East,
            CursorIcon::ResizeEast,
        ),
    ];
    for (i, (rect, dir, cursor)) in handles.into_iter().enumerate() {
        let resp = ui
            .interact(
                rect,
                egui::Id::new(("salinha-pip-resize", i)),
                Sense::drag(),
            )
            .on_hover_and_drag_cursor(cursor);
        if resp.drag_started() {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }
}
