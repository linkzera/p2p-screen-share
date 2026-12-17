use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use axum::extract::ws::Message;
use rand::Rng;
use salinha_protocol::{
    is_supported_protocol_version, parse_client_message, sanitize_display_name, ClientMessage,
    PeerInfo, ServerMessage, MAX_PARTICIPANTS, PROTOCOL_VERSION, ROOM_CODE_LENGTH,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use tracing::warn;
use uuid::Uuid;

use crate::SignalingConfig;

const ROOM_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const JOIN_WINDOW: Duration = Duration::from_secs(60);
const ICE_SERVERS_FETCHES_PER_MINUTE: usize = 120;
const MAX_ENDED_ROOMS: usize = 10_000;

pub type PeerSender = mpsc::Sender<Message>;

pub struct Peer {
    pub id: String,
    pub tx: PeerSender,
    pub ip: String,
    pub room_code: Option<String>,
    pub display_name: String,
    pub is_streaming: bool,
    pub rate_tokens: f64,
    pub rate_last_refill: Instant,
    pub rate_violations: u32,
}

pub struct Room {
    pub code: String,
    pub participants: HashSet<String>,
    pub next_participant_number: usize,
    pub password_hash: Option<[u8; 32]>,
}

pub struct SignalingState {
    pub config: SignalingConfig,
    pub peers: HashMap<String, Peer>,
    pub rooms: HashMap<String, Room>,
    /// Códigos encerrados deliberadamente (último `leave-room` explícito) até
    /// o instante de expiração — paridade com `endedRooms` do servidor TS.
    pub ended_rooms: HashMap<String, Instant>,
    pub connections_by_ip: HashMap<String, usize>,
    pub join_attempts_by_ip: HashMap<String, Vec<Instant>>,
    pub ice_servers_fetches_by_ip: HashMap<String, Vec<Instant>>,
}

impl SignalingState {
    pub fn new(config: SignalingConfig) -> Self {
        Self {
            config,
            peers: HashMap::new(),
            rooms: HashMap::new(),
            ended_rooms: HashMap::new(),
            connections_by_ip: HashMap::new(),
            join_attempts_by_ip: HashMap::new(),
            ice_servers_fetches_by_ip: HashMap::new(),
        }
    }

    pub fn record_ice_servers_fetch(&mut self, ip: &str) -> bool {
        let now = Instant::now();
        let cutoff = now.checked_sub(JOIN_WINDOW);

        let allowed = {
            let entry = self
                .ice_servers_fetches_by_ip
                .entry(ip.to_owned())
                .or_default();
            if let Some(cutoff) = cutoff {
                entry.retain(|&t| t > cutoff);
            }
            if entry.len() >= ICE_SERVERS_FETCHES_PER_MINUTE {
                false
            } else {
                entry.push(now);
                true
            }
        };

        if self.ice_servers_fetches_by_ip.len() > 10_000 {
            if let Some(cutoff) = cutoff {
                self.ice_servers_fetches_by_ip
                    .retain(|_, stamps| stamps.iter().any(|&t| t > cutoff));
            }
        }

        allowed
    }

    pub fn can_accept_connection(&self, ip: &str) -> bool {
        if self.peers.len() >= self.config.max_peers {
            return false;
        }
        let ip_count = self.connections_by_ip.get(ip).copied().unwrap_or(0);
        ip_count < self.config.max_connections_per_ip
    }

    pub fn register_peer(&mut self, ip: String, tx: PeerSender) -> String {
        let peer_id = Uuid::new_v4().to_string();
        *self.connections_by_ip.entry(ip.clone()).or_insert(0) += 1;
        let peer = Peer {
            id: peer_id.clone(),
            tx,
            ip,
            room_code: None,
            display_name: String::new(),
            is_streaming: false,
            rate_tokens: self.config.rate_limit.capacity,
            rate_last_refill: Instant::now(),
            rate_violations: 0,
        };
        self.peers.insert(peer_id.clone(), peer);
        peer_id
    }

    pub fn unregister_peer(&mut self, peer_id: &str) {
        self.leave_current_room(peer_id, false);
        if let Some(peer) = self.peers.remove(peer_id) {
            if let Some(count) = self.connections_by_ip.get_mut(&peer.ip) {
                if *count <= 1 {
                    self.connections_by_ip.remove(&peer.ip);
                } else {
                    *count -= 1;
                }
            }
        }
    }

    pub fn leave_current_room(&mut self, peer_id: &str, mark_ended: bool) {
        let old_room_code = {
            let Some(peer) = self.peers.get_mut(peer_id) else {
                return;
            };
            peer.is_streaming = false;
            peer.room_code.take()
        };

        let Some(room_code) = old_room_code else {
            return;
        };

        let remaining_peers: Vec<String> = {
            let Some(room) = self.rooms.get_mut(&room_code) else {
                return;
            };
            room.participants.remove(peer_id);
            if room.participants.is_empty() {
                self.rooms.remove(&room_code);
                if mark_ended {
                    // Encerramento deliberado ("Sair da sala"): bloqueia o
                    // código por um TTL para que reconectores automáticos não
                    // recriem a sala sozinhos.
                    let now = Instant::now();
                    self.ended_rooms
                        .retain(|_, &mut expires_at| expires_at > now);
                    if self.ended_rooms.len() >= MAX_ENDED_ROOMS {
                        if let Some(oldest_code) = self
                            .ended_rooms
                            .iter()
                            .min_by_key(|(_, &expires_at)| expires_at)
                            .map(|(code, _)| code.clone())
                        {
                            self.ended_rooms.remove(&oldest_code);
                        }
                    }
                    self.ended_rooms
                        .insert(room_code, now + self.config.ended_room_ttl);
                }
                return;
            }
            room.participants.iter().cloned().collect()
        };

        let msg = ServerMessage::PeerLeft {
            peer_id: peer_id.to_owned(),
        };
        self.send_to_peers(&remaining_peers, &msg);
    }

    /// True quando o código foi encerrado com `leave-room` explícito e o TTL
    /// ainda não expirou (remove entradas vencidas na consulta).
    fn is_ended_room(&mut self, room_code: &str) -> bool {
        let Some(&expires_at) = self.ended_rooms.get(room_code) else {
            return false;
        };
        if expires_at > Instant::now() {
            return true;
        }
        self.ended_rooms.remove(room_code);
        false
    }

    fn send_to_peer(&self, peer_id: &str, msg: &ServerMessage) {
        let Some(peer) = self.peers.get(peer_id) else {
            return;
        };
        send_msg(peer_id, &peer.tx, msg);
    }

    fn send_to_peers(&self, peer_ids: &[String], msg: &ServerMessage) {
        let Ok(json) = serde_json::to_string(msg) else {
            return;
        };
        let payload: axum::extract::ws::Utf8Bytes = json.into();
        for id in peer_ids {
            if let Some(peer) = self.peers.get(id) {
                if peer.tx.try_send(Message::Text(payload.clone())).is_err() {
                    // Fila cheia = cliente lento/desconectando; o relay de
                    // mensagens críticas (offers/ICE) não pode cair em silêncio.
                    warn!("[signaling] fila do peer {id} cheia; mensagem descartada");
                }
            }
        }
    }

    fn consume_rate_token(&mut self, peer_id: &str) -> Result<(), bool> {
        let Some(peer) = self.peers.get_mut(peer_id) else {
            return Err(true);
        };
        let now = Instant::now();
        let elapsed_secs = now
            .saturating_duration_since(peer.rate_last_refill)
            .as_secs_f64();
        peer.rate_last_refill = now;
        peer.rate_tokens = (peer.rate_tokens
            + elapsed_secs * self.config.rate_limit.refill_per_second)
            .min(self.config.rate_limit.capacity);

        if peer.rate_tokens < 1.0 {
            peer.rate_violations += 1;
            let should_disconnect = peer.rate_violations >= self.config.rate_limit.max_violations;
            return Err(should_disconnect);
        }

        peer.rate_tokens -= 1.0;
        Ok(())
    }

    fn record_join_attempt(&mut self, ip: &str) -> bool {
        let now = Instant::now();
        let cutoff = now.checked_sub(JOIN_WINDOW);

        let allowed = {
            let entry = self.join_attempts_by_ip.entry(ip.to_owned()).or_default();
            if let Some(cutoff) = cutoff {
                entry.retain(|&t| t > cutoff);
            }
            if entry.len() >= self.config.join_attempts_per_minute {
                false
            } else {
                entry.push(now);
                true
            }
        };

        if self.join_attempts_by_ip.len() > 10_000 {
            if let Some(cutoff) = cutoff {
                self.join_attempts_by_ip
                    .retain(|_, stamps| stamps.iter().any(|&t| t > cutoff));
            }
        }

        allowed
    }

    fn generate_room_code(&self) -> Result<String, ()> {
        let mut rng = rand::rng();
        let now = Instant::now();
        for _ in 0..20 {
            let code: String = (0..ROOM_CODE_LENGTH)
                .map(|_| {
                    let idx = rng.random_range(0..ROOM_ALPHABET.len());
                    ROOM_ALPHABET[idx] as char
                })
                .collect();
            // Tombstone já expirado não bloqueia o código novo (paridade com
            // o `isRoomEnded` do servidor TS na geração).
            let ended = self
                .ended_rooms
                .get(&code)
                .is_some_and(|&expires_at| expires_at > now);
            if !self.rooms.contains_key(&code) && !ended {
                return Ok(code);
            }
        }
        Err(())
    }

    /// Processes a single incoming client JSON message. Returns `true` if the
    /// connection should be terminated (e.g. repeated rate limit violations).
    pub fn handle_raw_message(&mut self, peer_id: &str, raw: &str) -> bool {
        if let Err(should_disconnect) = self.consume_rate_token(peer_id) {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "RATE_LIMITED".into(),
                    message: "Muitas mensagens em pouco tempo. Aguarde um instante.".into(),
                },
            );
            return should_disconnect;
        }

        let Some(msg) = parse_client_message(raw) else {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "INVALID_MESSAGE".into(),
                    message: "Invalid signaling message".into(),
                },
            );
            return false;
        };

        match msg {
            ClientMessage::CreateRoom {
                display_name,
                password,
                protocol_version,
            } => self.handle_create_room(peer_id, display_name, password, protocol_version),
            ClientMessage::JoinRoom {
                room_code,
                display_name,
                password,
                protocol_version,
            } => {
                self.handle_join_room(peer_id, room_code, display_name, password, protocol_version)
            }
            ClientMessage::StreamState { is_streaming } => {
                self.handle_stream_state(peer_id, is_streaming)
            }
            ClientMessage::ReceiverState {
                target_peer_id,
                stream_peer_id,
                receiving,
            } => self.handle_receiver_state(peer_id, target_peer_id, stream_peer_id, receiving),
            ClientMessage::Offer {
                target_peer_id,
                stream_peer_id,
                sdp,
            } => self.handle_relay_offer(peer_id, target_peer_id, stream_peer_id, sdp),
            ClientMessage::Answer {
                target_peer_id,
                stream_peer_id,
                sdp,
            } => self.handle_relay_answer(peer_id, target_peer_id, stream_peer_id, sdp),
            ClientMessage::IceCandidate {
                target_peer_id,
                stream_peer_id,
                candidate,
            } => self.handle_relay_ice(peer_id, target_peer_id, stream_peer_id, candidate),
            ClientMessage::LeaveRoom => {
                self.leave_current_room(peer_id, true);
            }
        }

        false
    }

    fn handle_create_room(
        &mut self,
        peer_id: &str,
        display_name: Option<String>,
        password: Option<String>,
        protocol_version: Option<u32>,
    ) {
        if !is_supported_protocol_version(protocol_version) {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "UNSUPPORTED_PROTOCOL".into(),
                    message:
                        "Cliente mais novo que o servidor. Atualize o servidor de sinalização."
                            .into(),
                },
            );
            return;
        }

        let Some(ip) = self.peers.get(peer_id).map(|p| p.ip.clone()) else {
            return;
        };
        if !self.record_join_attempt(&ip) {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "RATE_LIMITED".into(),
                    message: "Muitas tentativas de sala. Aguarde um minuto.".into(),
                },
            );
            return;
        }

        if self.rooms.len() >= self.config.max_rooms {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "SERVER_FULL".into(),
                    message: "Servidor cheio no momento. Tente novamente mais tarde.".into(),
                },
            );
            return;
        }

        self.leave_current_room(peer_id, false);

        let Ok(room_code) = self.generate_room_code() else {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "INTERNAL_ERROR".into(),
                    message: "Erro interno ao processar a mensagem.".into(),
                },
            );
            return;
        };

        let mut room = Room {
            code: room_code.clone(),
            participants: HashSet::from([peer_id.to_owned()]),
            next_participant_number: 1,
            password_hash: password.as_deref().map(hash_room_password),
        };
        let resolved_name = resolve_display_name(display_name.as_deref(), &mut room);
        self.rooms.insert(room_code.clone(), room);

        if let Some(peer) = self.peers.get_mut(peer_id) {
            peer.room_code = Some(room_code.clone());
            peer.is_streaming = false;
            peer.display_name = resolved_name.clone();
        }

        self.send_to_peer(
            peer_id,
            &ServerMessage::RoomCreated {
                room_code,
                peer_id: peer_id.to_owned(),
                display_name: resolved_name,
                protocol_version: Some(PROTOCOL_VERSION),
            },
        );
    }

    fn handle_join_room(
        &mut self,
        peer_id: &str,
        room_code: String,
        display_name: Option<String>,
        password: Option<String>,
        protocol_version: Option<u32>,
    ) {
        if !is_supported_protocol_version(protocol_version) {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "UNSUPPORTED_PROTOCOL".into(),
                    message:
                        "Cliente mais novo que o servidor. Atualize o servidor de sinalização."
                            .into(),
                },
            );
            return;
        }

        let Some(ip) = self.peers.get(peer_id).map(|p| p.ip.clone()) else {
            return;
        };
        if !self.record_join_attempt(&ip) {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "RATE_LIMITED".into(),
                    message: "Muitas tentativas de sala. Aguarde um minuto.".into(),
                },
            );
            return;
        }

        let current_room = self.peers.get(peer_id).and_then(|p| p.room_code.clone());
        if let Some(existing_room) = self.rooms.get(&room_code) {
            if current_room.as_deref() == Some(room_code.as_str()) {
                self.send_to_peer(
                    peer_id,
                    &ServerMessage::Error {
                        code: "ALREADY_IN_ROOM".into(),
                        message: "Você já está nesta sala.".into(),
                    },
                );
                return;
            }
            if existing_room.participants.len() >= MAX_PARTICIPANTS {
                self.send_to_peer(
                    peer_id,
                    &ServerMessage::Error {
                        code: "ROOM_FULL".into(),
                        message: format!("Sala cheia (máximo {MAX_PARTICIPANTS} participantes)."),
                    },
                );
                return;
            }
            if !password_matches(existing_room, password.as_deref()) {
                self.send_to_peer(
                    peer_id,
                    &ServerMessage::Error {
                        code: "INVALID_PASSWORD".into(),
                        message: "Senha da sala inválida ou ausente.".into(),
                    },
                );
                return;
            }
        }

        // Código encerrado é rejeitado ANTES de sair da sala atual: um join
        // recusado não pode derrubar o participante da sala em que já está
        // (paridade com a ordem de validação do servidor TS).
        if !self.rooms.contains_key(&room_code) && self.is_ended_room(&room_code) {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "ROOM_ENDED".into(),
                    message: "A sala foi encerrada. Crie ou entre em outra sala.".into(),
                },
            );
            return;
        }

        if !self.rooms.contains_key(&room_code) && self.rooms.len() >= self.config.max_rooms {
            self.send_to_peer(
                peer_id,
                &ServerMessage::Error {
                    code: "SERVER_FULL".into(),
                    message: "Servidor cheio no momento. Tente novamente mais tarde.".into(),
                },
            );
            return;
        }

        self.leave_current_room(peer_id, false);

        if !self.rooms.contains_key(&room_code) {
            self.rooms.insert(
                room_code.clone(),
                Room {
                    code: room_code.clone(),
                    participants: HashSet::new(),
                    next_participant_number: 1,
                    password_hash: password.as_deref().map(hash_room_password),
                },
            );
        }

        let existing_ids: Vec<String> = self
            .rooms
            .get(&room_code)
            .map(|r| r.participants.iter().cloned().collect())
            .unwrap_or_default();

        let existing_peers: Vec<PeerInfo> = existing_ids
            .iter()
            .filter_map(|id| self.peers.get(id))
            .map(to_peer_info)
            .collect();

        let resolved_name = {
            let Some(room) = self.rooms.get_mut(&room_code) else {
                return;
            };
            room.participants.insert(peer_id.to_owned());
            resolve_display_name(display_name.as_deref(), room)
        };

        if let Some(peer) = self.peers.get_mut(peer_id) {
            peer.room_code = Some(room_code.clone());
            peer.is_streaming = false;
            peer.display_name = resolved_name.clone();
        }

        self.send_to_peer(
            peer_id,
            &ServerMessage::RoomJoined {
                room_code,
                peer_id: peer_id.to_owned(),
                display_name: resolved_name.clone(),
                peers: existing_peers,
                protocol_version: Some(PROTOCOL_VERSION),
            },
        );

        let joined_msg = ServerMessage::PeerJoined {
            peer: PeerInfo {
                peer_id: peer_id.to_owned(),
                display_name: resolved_name,
                is_streaming: false,
            },
        };
        self.send_to_peers(&existing_ids, &joined_msg);
    }

    fn handle_stream_state(&mut self, peer_id: &str, is_streaming: bool) {
        let Some(room_code) = self.peers.get(peer_id).and_then(|p| p.room_code.clone()) else {
            self.send_not_in_room(peer_id);
            return;
        };

        let Some(peer) = self.peers.get_mut(peer_id) else {
            return;
        };
        if peer.is_streaming == is_streaming {
            return;
        }
        peer.is_streaming = is_streaming;

        let targets: Vec<String> = self
            .rooms
            .get(&room_code)
            .map(|r| {
                r.participants
                    .iter()
                    .filter(|id| id.as_str() != peer_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        self.send_to_peers(
            &targets,
            &ServerMessage::PeerStreamState {
                peer_id: peer_id.to_owned(),
                is_streaming,
            },
        );
    }

    fn handle_receiver_state(
        &mut self,
        peer_id: &str,
        target_peer_id: String,
        stream_peer_id: String,
        receiving: bool,
    ) {
        let Some(sender_room) = self.peers.get(peer_id).and_then(|p| p.room_code.clone()) else {
            self.send_not_in_room(peer_id);
            return;
        };

        let target_valid = self
            .peers
            .get(&target_peer_id)
            .is_some_and(|t| t.id != peer_id && t.room_code.as_deref() == Some(&sender_room));
        if !target_valid {
            self.send_target_not_found(peer_id);
            return;
        }

        if stream_peer_id != target_peer_id {
            self.send_invalid_stream_peer(peer_id);
            return;
        }

        self.send_to_peer(
            &target_peer_id,
            &ServerMessage::ReceiverState {
                from_peer_id: peer_id.to_owned(),
                stream_peer_id,
                receiving,
            },
        );
    }

    fn validate_relay_target(&mut self, peer_id: &str, target_peer_id: &str) -> Result<(), ()> {
        let Some(sender_room) = self.peers.get(peer_id).and_then(|p| p.room_code.clone()) else {
            self.send_not_in_room(peer_id);
            return Err(());
        };
        let target_valid = self
            .peers
            .get(target_peer_id)
            .is_some_and(|t| t.id != peer_id && t.room_code.as_deref() == Some(&sender_room));
        if !target_valid {
            self.send_target_not_found(peer_id);
            return Err(());
        }
        Ok(())
    }

    fn handle_relay_offer(
        &mut self,
        peer_id: &str,
        target_peer_id: String,
        stream_peer_id: String,
        sdp: salinha_protocol::SessionDescriptionPayload,
    ) {
        if self
            .validate_relay_target(peer_id, &target_peer_id)
            .is_err()
        {
            return;
        }
        if stream_peer_id != peer_id {
            self.send_invalid_stream_peer(peer_id);
            return;
        }
        self.send_to_peer(
            &target_peer_id,
            &ServerMessage::Offer {
                from_peer_id: peer_id.to_owned(),
                stream_peer_id,
                sdp,
            },
        );
    }

    fn handle_relay_answer(
        &mut self,
        peer_id: &str,
        target_peer_id: String,
        stream_peer_id: String,
        sdp: salinha_protocol::SessionDescriptionPayload,
    ) {
        if self
            .validate_relay_target(peer_id, &target_peer_id)
            .is_err()
        {
            return;
        }
        if stream_peer_id != target_peer_id {
            self.send_invalid_stream_peer(peer_id);
            return;
        }
        self.send_to_peer(
            &target_peer_id,
            &ServerMessage::Answer {
                from_peer_id: peer_id.to_owned(),
                stream_peer_id,
                sdp,
            },
        );
    }

    fn handle_relay_ice(
        &mut self,
        peer_id: &str,
        target_peer_id: String,
        stream_peer_id: String,
        candidate: salinha_protocol::IceCandidatePayload,
    ) {
        if self
            .validate_relay_target(peer_id, &target_peer_id)
            .is_err()
        {
            return;
        }
        if stream_peer_id != peer_id && stream_peer_id != target_peer_id {
            self.send_invalid_stream_peer(peer_id);
            return;
        }
        self.send_to_peer(
            &target_peer_id,
            &ServerMessage::IceCandidate {
                from_peer_id: peer_id.to_owned(),
                stream_peer_id,
                candidate,
            },
        );
    }

    fn send_not_in_room(&self, peer_id: &str) {
        self.send_to_peer(
            peer_id,
            &ServerMessage::Error {
                code: "NOT_IN_ROOM".into(),
                message: "Entre em uma sala primeiro.".into(),
            },
        );
    }

    fn send_target_not_found(&self, peer_id: &str) {
        self.send_to_peer(
            peer_id,
            &ServerMessage::Error {
                code: "TARGET_NOT_FOUND".into(),
                message: "Participante não encontrado na sala.".into(),
            },
        );
    }

    fn send_invalid_stream_peer(&self, peer_id: &str) {
        self.send_to_peer(
            peer_id,
            &ServerMessage::Error {
                code: "INVALID_STREAM_PEER".into(),
                message: "Identificador de transmissão inválido.".into(),
            },
        );
    }
}

fn send_msg(peer_id: &str, tx: &PeerSender, msg: &ServerMessage) {
    if let Ok(json) = serde_json::to_string(msg) {
        if tx.try_send(Message::Text(json.into())).is_err() {
            warn!("[signaling] fila do peer {peer_id} cheia; mensagem descartada");
        }
    }
}

fn to_peer_info(peer: &Peer) -> PeerInfo {
    PeerInfo {
        peer_id: peer.id.clone(),
        display_name: peer.display_name.clone(),
        is_streaming: peer.is_streaming,
    }
}

fn resolve_display_name(raw: Option<&str>, room: &mut Room) -> String {
    if let Some(name) = raw {
        let sanitized = sanitize_display_name(name);
        if !sanitized.is_empty() {
            return sanitized;
        }
    }
    let num = room.next_participant_number;
    room.next_participant_number += 1;
    format!("Participante {num}")
}

fn hash_room_password(password: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(password.as_bytes());
    hasher.finalize().into()
}

fn password_matches(room: &Room, password: Option<&str>) -> bool {
    let Some(expected) = room.password_hash else {
        return true;
    };
    let Some(pw) = password else {
        return false;
    };
    let actual = hash_room_password(pw);
    bool::from(expected.ct_eq(&actual))
}
