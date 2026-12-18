use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use salinha_protocol::{
    ClientMessage, IceCandidatePayload, SdpType, ServerMessage, SessionDescriptionPayload,
};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid, Pt, Rid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use thiserror::Error;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::ice_path::{pair_changed, summarize_selected_pair, IcePathSummary};
use crate::{stun, turn::TurnSession, EncodedAudioFrame, EncodedVideoFrame, InboundVideoStats};

static CRYPTO_INIT: Once = Once::new();

fn ensure_crypto_provider() {
    CRYPTO_INIT.call_once(|| {
        str0m::crypto::from_feature_flags().install_process_default();
    });
}

#[derive(Debug, Error)]
pub enum RtcError {
    #[error("WebRTC error: {0}")]
    Str0m(#[from] str0m::RtcError),
    #[error("SDP parse error: {0}")]
    Sdp(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub enum RtcEvent {
    OutboundSignal(ClientMessage),
    InboundVideo {
        peer_id: String,
        frame: EncodedVideoFrame,
    },
    InboundAudio {
        peer_id: String,
        frame: EncodedAudioFrame,
    },
    InboundStats {
        peer_id: String,
        stats: InboundVideoStats,
    },
    PeerConnected {
        peer_id: String,
        outbound: bool,
    },
    PeerDisconnected {
        peer_id: String,
        outbound: bool,
    },
    KeyframeRequested,
    /// Nominated ICE path for observability and relay bitrate policy.
    IcePathSelected {
        peer_id: String,
        outbound: bool,
        local_kind: String,
        remote_kind: String,
        transport: String,
        via_relay: bool,
    },
    OutboundRelayPath {
        peer_id: String,
        active: bool,
    },
    Error {
        peer_id: Option<String>,
        message: String,
    },
}

enum PeerCtrlCmd {
    AcceptAnswer(String),
    AddRemoteCandidate(IceCandidatePayload),
    SetPaused(bool),
    Close,
}

enum PeerMediaCmd {
    SendVideo(Arc<EncodedVideoFrame>),
    SendAudio(Arc<EncodedAudioFrame>),
}

/// Como uma sessão outbound terminou: fechamento intencional (peer saiu,
/// stream parou) ou falha (ICE/DTLS morreu) — falhas são reiniciadas pelo
/// wrapper com novas tentativas, igual ao `restartOutboundAfterFailure`
/// do Electron.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutboundExit {
    Closed,
    Failed,
}

/// Tentativas de recuperação de uma conexão outbound após falha
/// (paridade com `MAX_OUTBOUND_RESTART_ATTEMPTS` do Electron).
pub const MAX_OUTBOUND_RESTART_ATTEMPTS: u32 = 3;

/// Graça após `IceConnectionState::Disconnected` antes de declarar a sessão
/// morta: desconexões transitórias de consentimento se recuperam sozinhas.
const ICE_DISCONNECTED_GRACE: Duration = Duration::from_secs(10);

struct OutboundHandle {
    ctrl_tx: mpsc::UnboundedSender<PeerCtrlCmd>,
    media_tx: mpsc::Sender<PeerMediaCmd>,
}

struct InboundHandle {
    ctrl_tx: mpsc::UnboundedSender<PeerCtrlCmd>,
}

/// Manages symmetric unidirectional WebRTC connections via `str0m`:
/// - Outbound sessions (`streamPeerId == local_peer_id`) push single-encoded frames to each remote peer.
/// - Inbound sessions (`streamPeerId == remote_peer_id`) decode/emit media from remote broadcasters.
pub struct RoomRtcManager {
    local_peer_id: String,
    remote_peer_ids: HashSet<String>,
    paused_outbound_peers: HashSet<String>,
    outbound_peers: HashMap<String, OutboundHandle>,
    inbound_peers: HashMap<String, InboundHandle>,
    is_streaming: bool,
    event_tx: mpsc::Sender<RtcEvent>,
}

impl RoomRtcManager {
    pub fn new(local_peer_id: impl Into<String>) -> (Self, mpsc::Receiver<RtcEvent>) {
        ensure_crypto_provider();
        let (event_tx, event_rx) = mpsc::channel(512);
        let manager = Self {
            local_peer_id: local_peer_id.into(),
            remote_peer_ids: HashSet::new(),
            paused_outbound_peers: HashSet::new(),
            outbound_peers: HashMap::new(),
            inbound_peers: HashMap::new(),
            is_streaming: false,
            event_tx,
        };
        (manager, event_rx)
    }

    pub fn local_peer_id(&self) -> &str {
        &self.local_peer_id
    }

    pub fn outbound_peer_count(&self) -> usize {
        self.outbound_peers.len()
    }

    pub fn is_peer_paused(&self, peer_id: &str) -> bool {
        self.paused_outbound_peers.contains(peer_id)
    }

    pub fn set_initial_peers(&mut self, peer_ids: impl IntoIterator<Item = String>) {
        for peer_id in peer_ids {
            self.handle_peer_joined(peer_id);
        }
    }

    pub fn handle_peer_joined(&mut self, peer_id: String) {
        if peer_id == self.local_peer_id {
            return;
        }
        self.remote_peer_ids.insert(peer_id.clone());
        if self.is_streaming && !self.outbound_peers.contains_key(&peer_id) {
            self.spawn_outbound(peer_id);
        }
    }

    pub fn handle_peer_left(&mut self, peer_id: &str) {
        self.remote_peer_ids.remove(peer_id);
        self.paused_outbound_peers.remove(peer_id);
        if let Some(handle) = self.outbound_peers.remove(peer_id) {
            let _ = handle.ctrl_tx.send(PeerCtrlCmd::Close);
        }
        if let Some(handle) = self.inbound_peers.remove(peer_id) {
            let _ = handle.ctrl_tx.send(PeerCtrlCmd::Close);
        }
    }

    pub fn set_streaming(&mut self, streaming: bool) {
        self.is_streaming = streaming;
        if streaming {
            let targets: Vec<String> = self.remote_peer_ids.iter().cloned().collect();
            for target in targets {
                if !self.outbound_peers.contains_key(&target) {
                    self.spawn_outbound(target);
                }
            }
        } else {
            for (_, handle) in self.outbound_peers.drain() {
                let _ = handle.ctrl_tx.send(PeerCtrlCmd::Close);
            }
        }
    }

    /// Zero-copy fan-out of an already-encoded H.264 frame to all unpaused outbound peers.
    pub fn broadcast_video_frame(&self, frame: Arc<EncodedVideoFrame>) {
        for (peer_id, handle) in &self.outbound_peers {
            if self.paused_outbound_peers.contains(peer_id) {
                continue;
            }
            let _ = handle
                .media_tx
                .try_send(PeerMediaCmd::SendVideo(Arc::clone(&frame)));
        }
    }

    /// Zero-copy fan-out of an already-encoded Opus audio frame to active outbound peers.
    pub fn broadcast_audio_frame(&self, frame: Arc<EncodedAudioFrame>) {
        for (peer_id, handle) in &self.outbound_peers {
            if self.paused_outbound_peers.contains(peer_id) {
                continue;
            }
            let _ = handle
                .media_tx
                .try_send(PeerMediaCmd::SendAudio(Arc::clone(&frame)));
        }
    }

    pub fn handle_receiver_state(
        &mut self,
        from_peer_id: &str,
        stream_peer_id: &str,
        receiving: bool,
    ) {
        if stream_peer_id != self.local_peer_id || from_peer_id == self.local_peer_id {
            return;
        }
        if receiving {
            self.paused_outbound_peers.remove(from_peer_id);
        } else {
            self.paused_outbound_peers.insert(from_peer_id.to_owned());
        }
        if let Some(handle) = self.outbound_peers.get(from_peer_id) {
            let _ = handle.ctrl_tx.send(PeerCtrlCmd::SetPaused(!receiving));
        }
        if receiving {
            let _ = self.event_tx.try_send(RtcEvent::KeyframeRequested);
        }
    }

    pub fn handle_signaling_message(&mut self, msg: ServerMessage) {
        match msg {
            ServerMessage::RoomCreated { peer_id, .. } => {
                self.local_peer_id = peer_id;
            }
            ServerMessage::RoomJoined { peer_id, peers, .. } => {
                self.local_peer_id = peer_id;
                let ids: Vec<String> = peers.into_iter().map(|p| p.peer_id).collect();
                self.set_initial_peers(ids);
            }
            ServerMessage::PeerJoined { peer } => {
                self.handle_peer_joined(peer.peer_id);
            }
            ServerMessage::PeerLeft { peer_id } => {
                self.handle_peer_left(&peer_id);
            }
            ServerMessage::PeerStreamState {
                peer_id,
                is_streaming,
            } => {
                if !is_streaming {
                    if let Some(handle) = self.inbound_peers.remove(&peer_id) {
                        let _ = handle.ctrl_tx.send(PeerCtrlCmd::Close);
                    }
                }
            }
            ServerMessage::ReceiverState {
                from_peer_id,
                stream_peer_id,
                receiving,
            } => {
                self.handle_receiver_state(&from_peer_id, &stream_peer_id, receiving);
            }
            ServerMessage::Offer {
                from_peer_id,
                stream_peer_id,
                sdp,
            } => {
                if stream_peer_id != from_peer_id {
                    return;
                }
                self.spawn_inbound(from_peer_id, stream_peer_id, sdp.sdp);
            }
            ServerMessage::Answer {
                from_peer_id,
                stream_peer_id,
                sdp,
            } => {
                if stream_peer_id != self.local_peer_id {
                    return;
                }
                if let Some(handle) = self.outbound_peers.get(&from_peer_id) {
                    let _ = handle.ctrl_tx.send(PeerCtrlCmd::AcceptAnswer(sdp.sdp));
                }
            }
            ServerMessage::IceCandidate {
                from_peer_id,
                stream_peer_id,
                candidate,
            } => {
                if stream_peer_id == self.local_peer_id {
                    if let Some(handle) = self.outbound_peers.get(&from_peer_id) {
                        let _ = handle
                            .ctrl_tx
                            .send(PeerCtrlCmd::AddRemoteCandidate(candidate));
                    }
                } else if stream_peer_id == from_peer_id {
                    if let Some(handle) = self.inbound_peers.get(&stream_peer_id) {
                        let _ = handle
                            .ctrl_tx
                            .send(PeerCtrlCmd::AddRemoteCandidate(candidate));
                    }
                }
            }
            ServerMessage::Error { .. } => {}
        }
    }

    pub fn close_all(&mut self) {
        self.set_streaming(false);
        for (_, handle) in self.inbound_peers.drain() {
            let _ = handle.ctrl_tx.send(PeerCtrlCmd::Close);
        }
        self.remote_peer_ids.clear();
        self.paused_outbound_peers.clear();
    }

    fn spawn_outbound(&mut self, target_peer_id: String) {
        if let Some(prev) = self.outbound_peers.remove(&target_peer_id) {
            let _ = prev.ctrl_tx.send(PeerCtrlCmd::Close);
        }
        let initially_paused = self.paused_outbound_peers.contains(&target_peer_id);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let (media_tx, media_rx) = mpsc::channel(32);
        self.outbound_peers
            .insert(target_peer_id.clone(), OutboundHandle { ctrl_tx, media_tx });

        let local_peer_id = self.local_peer_id.clone();
        let event_tx = self.event_tx.clone();

        tokio::spawn(async move {
            let mut ctrl_rx = ctrl_rx;
            let mut media_rx = media_rx;
            let mut attempts = 0u32;
            let mut ever_connected = false;
            loop {
                let result = run_outbound_session(
                    local_peer_id.clone(),
                    target_peer_id.clone(),
                    initially_paused && attempts == 0,
                    &mut ctrl_rx,
                    &mut media_rx,
                    event_tx.clone(),
                )
                .await;
                let (exit, connected) = match result {
                    Ok(pair) => pair,
                    Err(err) => {
                        warn!("[rtc] sessão outbound falhou para {target_peer_id}: {err}");
                        (OutboundExit::Failed, false)
                    }
                };
                ever_connected |= connected;
                if exit == OutboundExit::Closed {
                    break;
                }
                if attempts >= MAX_OUTBOUND_RESTART_ATTEMPTS {
                    let _ = event_tx
                        .send(RtcEvent::Error {
                            peer_id: Some(target_peer_id.clone()),
                            message: "Conexão P2P falhou após tentativas de recuperação".to_owned(),
                        })
                        .await;
                    break;
                }
                attempts += 1;
                debug!(
                    "[rtc] reiniciando outbound para {target_peer_id} (tentativa {attempts}/{MAX_OUTBOUND_RESTART_ATTEMPTS})"
                );
                tokio::time::sleep(Duration::from_millis(300 * attempts as u64)).await;
            }
            if ever_connected {
                let _ = event_tx
                    .send(RtcEvent::PeerDisconnected {
                        peer_id: target_peer_id,
                        outbound: true,
                    })
                    .await;
            }
        });
    }

    fn spawn_inbound(&mut self, from_peer_id: String, stream_peer_id: String, offer_sdp: String) {
        if let Some(prev) = self.inbound_peers.remove(&stream_peer_id) {
            let _ = prev.ctrl_tx.send(PeerCtrlCmd::Close);
        }
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        self.inbound_peers
            .insert(stream_peer_id.clone(), InboundHandle { ctrl_tx });

        let event_tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Err(err) = run_inbound_session(
                from_peer_id,
                stream_peer_id.clone(),
                offer_sdp,
                ctrl_rx,
                event_tx.clone(),
            )
            .await
            {
                let _ = event_tx
                    .send(RtcEvent::Error {
                        peer_id: Some(stream_peer_id),
                        message: format!("Erro na sessão WebRTC inbound: {err}"),
                    })
                    .await;
            }
        });
    }
}

impl Drop for RoomRtcManager {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn build_rtc_instance(now: Instant) -> Rtc {
    RtcConfig::new()
        .clear_codecs()
        .enable_h264(true)
        .enable_opus(true, false)
        .set_stats_interval(Some(Duration::from_secs(1)))
        .build(now)
}

/// Sockets UDP da sessão ICE: IPv4 sempre; IPv6 quando o sistema permite
/// bind (dual-stack: candidatos host/srflx nas duas famílias).
struct PeerSockets {
    v4: UdpSocket,
    addr4: SocketAddr,
    v6: Option<UdpSocket>,
    addr6: Option<SocketAddr>,
    /// IPs primários de saída por família, usados para normalizar o destino
    /// local (`[::]:porta`/`0.0.0.0:porta` não casam com nenhum candidato).
    primary_v4_ip: Option<IpAddr>,
    primary_v6_ip: Option<IpAddr>,
}

impl PeerSockets {
    async fn bind() -> Result<Self, RtcError> {
        let v4 = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).await?;
        let addr4 = v4.local_addr()?;
        let (v6, addr6) = match UdpSocket::bind(SocketAddr::new(
            IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED),
            0,
        ))
        .await
        {
            Ok(sock) => {
                let addr = sock.local_addr().unwrap_or_else(|_| {
                    SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), 0)
                });
                (Some(sock), Some(addr))
            }
            Err(err) => {
                debug!("[rtc] socket IPv6 indisponível ({err}); sessão só IPv4");
                (None, None)
            }
        };
        Ok(Self {
            v4,
            addr4,
            v6,
            addr6,
            primary_v4_ip: None,
            primary_v6_ip: None,
        })
    }

    /// Envia para `dest` usando o socket da família correspondente.
    async fn send_to(&self, dest: &SocketAddr, bytes: &[u8]) -> std::io::Result<usize> {
        if dest.is_ipv6() {
            if let Some(sock) = &self.v6 {
                return sock.send_to(bytes, dest).await;
            }
        }
        self.v4.send_to(bytes, dest).await
    }

    /// Socket UDP correspondente à família do servidor TURN da sessão.
    fn for_turn(&self, session: &TurnSession) -> &UdpSocket {
        if session.server_addr().is_ipv6() {
            self.v6.as_ref().unwrap_or(&self.v4)
        } else {
            &self.v4
        }
    }
}

/// Recebe o próximo datagrama de qualquer socket da sessão.
/// Retorna `(len, origem, endereço local de destino)`.
async fn recv_peer_datagram(
    sockets: &PeerSockets,
    buf: &mut [u8],
    buf6: &mut [u8],
) -> std::io::Result<(usize, SocketAddr, SocketAddr)> {
    match &sockets.v6 {
        Some(v6) => {
            tokio::select! {
                res = sockets.v4.recv_from(buf) => res.map(|(len, from)| {
                    let dest = normalize_local_dest(sockets.addr4, sockets.primary_v4_ip, from);
                    (len, from, dest)
                }),
                res = v6.recv_from(buf6) => {
                    // Move o datagram v6 para o buffer principal do chamador.
                    let mapped = res.map(|(len, from)| {
                        let dest = match sockets.addr6 {
                            Some(addr6) => normalize_local_dest(addr6, sockets.primary_v6_ip, from),
                            None => sockets.addr4,
                        };
                        (len, from, dest)
                    });
                    if let Ok((len, _, _)) = mapped {
                        buf[..len].copy_from_slice(&buf6[..len]);
                    }
                    mapped
                }
            }
        }
        None => sockets.v4.recv_from(buf).await.map(|(len, from)| {
            let dest = normalize_local_dest(sockets.addr4, sockets.primary_v4_ip, from);
            (len, from, dest)
        }),
    }
}

async fn bind_and_add_local_candidates(
    rtc: &mut Rtc,
) -> Result<(PeerSockets, Option<IpAddr>, Option<TurnSession>), RtcError> {
    let mut sockets = PeerSockets::bind().await?;
    let socket = &sockets.v4;
    let port = sockets.addr4.port();
    let port6 = sockets.addr6.map(|addr| addr.port());

    // IPs locais de saída (primário por família) p/ candidatos host nas
    // duas famílias (socket IPv6 quando disponível).
    let probed_ips = stun::probe_local_ips();
    let primary_local_ip = probed_ips
        .iter()
        .find(|ip| ip.is_ipv4() && !ip.is_unspecified() && !ip.is_loopback())
        .copied();
    let primary_v6_ip = probed_ips
        .iter()
        .find(|ip| ip.is_ipv6() && !ip.is_unspecified() && !ip.is_loopback())
        .copied();
    sockets.primary_v4_ip = primary_local_ip;
    sockets.primary_v6_ip = primary_v6_ip;

    let mut host_ips: Vec<IpAddr> = probed_ips
        .iter()
        .copied()
        .filter(|ip| ip.is_ipv4() && !ip.is_unspecified())
        .collect();
    host_ips.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let host_ips = stun::dedupe_host_ip_candidates(host_ips);

    for ip in host_ips {
        let addr = SocketAddr::new(ip, port);
        if let Ok(candidate) = Candidate::host(addr, "udp") {
            rtc.add_local_candidate(candidate);
        }
    }
    if let (Some(ip6), Some(p6)) = (primary_v6_ip, port6) {
        let addr = SocketAddr::new(ip6, p6);
        if let Ok(candidate) = Candidate::host(addr, "udp") {
            rtc.add_local_candidate(candidate);
        }
    }

    let stun_servers = stun::parse_stun_servers_from_env();
    let v4_fut = stun::discover_public_addrs(socket, &stun_servers, Duration::from_millis(600));
    let v6_fut = async {
        if let Some(sock6) = &sockets.v6 {
            stun::discover_public_addrs(sock6, &stun_servers, Duration::from_millis(600)).await
        } else {
            Vec::new()
        }
    };
    let (v4_addrs, v6_addrs) = tokio::join!(v4_fut, v6_fut);

    for public_addr in v4_addrs {
        if public_addr.ip().is_unspecified() || public_addr.ip().is_loopback() {
            continue;
        }
        let base = SocketAddr::new(
            primary_local_ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            port,
        );
        if let Ok(candidate) = Candidate::server_reflexive(public_addr, base, "udp") {
            rtc.add_local_candidate(candidate);
        }
    }
    if let Some(p6) = port6 {
        for public_addr in v6_addrs {
            if public_addr.ip().is_unspecified() || public_addr.ip().is_loopback() {
                continue;
            }
            let base = SocketAddr::new(
                primary_v6_ip.unwrap_or(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)),
                p6,
            );
            if let Ok(candidate) = Candidate::server_reflexive(public_addr, base, "udp") {
                rtc.add_local_candidate(candidate);
            }
        }
    }

    // TURN relay (paridade com o Electron via VITE_ICE_SERVERS): tenta alocar
    // um endereço relayed; falha é não-fatal (segue com host/srflx).
    // Suportado: `turn:` UDP (IPv4+IPv6) e `turns:` TLS/TCP (IPv4+IPv6),
    // com MD5 ou SHA-256 negociado.
    let mut turn = None;
    let mut turn_servers = stun::parse_turn_servers_from_env();
    let mut refreshed_after_failure = false;
    let mut buffered = Vec::new();
    let local_socket_addr = socket.local_addr()?;
    // Credenciais TURN podem ter sido rotacionadas no servidor desde o último
    // fetch (ex.: restart do signaling gerou novas credenciais Metered). Se o
    // servidor rejeitar a autenticação, renova as credenciais uma vez e tenta
    // de novo — sem isso a sessão fica sem relay por horas de cache.
    'turn: while !turn_servers.is_empty() {
        let mut last_err: Option<crate::turn::TurnError> = None;
        for config in &turn_servers {
            match TurnSession::establish(socket, sockets.v6.as_ref(), config, &mut buffered).await {
                Ok(session) => {
                    let relayed = session.relayed_addr();
                    let base = if relayed.is_ipv6() {
                        SocketAddr::new(
                            primary_v6_ip.unwrap_or(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)),
                            port6.unwrap_or(port),
                        )
                    } else {
                        SocketAddr::new(
                            primary_local_ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                            port,
                        )
                    };
                    match Candidate::relayed(relayed, base, "udp") {
                        Ok(candidate) => {
                            rtc.add_local_candidate(candidate);
                            debug!("[rtc] candidato relayed {relayed} adicionado");
                            turn = Some(session);
                            break 'turn;
                        }
                        Err(err) => {
                            warn!("[rtc] candidato relayed inválido: {err:?}");
                        }
                    }
                }
                Err(err) => {
                    warn!("[rtc] TURN indisponível, tentando o próximo servidor: {err}");
                    last_err = Some(err);
                }
            }
        }
        let credentials_rejected = last_err.as_ref().is_some_and(|err| {
            matches!(
                err,
                crate::turn::TurnError::AuthFailed
                    | crate::turn::TurnError::ServerError(401 | 403 | 438)
            )
        });
        if credentials_rejected
            && !refreshed_after_failure
            && crate::ice_config::refresh_ice_servers_after_turn_failure().await
        {
            refreshed_after_failure = true;
            turn_servers = stun::parse_turn_servers_from_env();
            continue 'turn;
        }
        break;
    }
    // Reprocessa o que chegou durante o handshake (normalmente nada, pois
    // nenhum candidato foi trocado ainda; por segurança, não descarta).
    if !buffered.is_empty() {
        if let Some(session) = turn.as_ref() {
            let _ = feed_buffered(
                &mut *rtc,
                session,
                &mut buffered,
                local_socket_addr,
                primary_local_ip,
            );
        } else {
            for (from, bytes) in buffered.drain(..) {
                let dest = normalize_local_dest(local_socket_addr, primary_local_ip, from);
                if let Ok(receive) = Receive::new(Protocol::Udp, from, dest, &bytes) {
                    let _ = rtc.handle_input(Input::Receive(Instant::now(), receive));
                }
            }
        }
    }

    Ok((sockets, primary_local_ip, turn))
}

/// Drena frames já entregues pela pump TCP/TLS (`turns:`) para o str0m,
/// reusando o mesmo caminho dos datagramas amortecidos do UDP.
fn drain_turn_tcp(
    rtc: &mut Rtc,
    turn: &mut Option<TurnSession>,
    local_socket_addr: SocketAddr,
    primary_local_ip: Option<IpAddr>,
) -> Result<(), RtcError> {
    let Some(session) = turn.as_mut() else {
        return Ok(());
    };
    if !session.is_tcp() {
        return Ok(());
    }
    let msgs = session.drain_tcp_messages();
    if msgs.is_empty() {
        return Ok(());
    }
    let server = session.server_addr();
    let mut buffered: Vec<crate::turn::BufferedDatagram> =
        msgs.into_iter().map(|bytes| (server, bytes)).collect();
    feed_buffered(
        rtc,
        session,
        &mut buffered,
        local_socket_addr,
        primary_local_ip,
    )
}

/// Reprocessa datagramas amortecidos durante operações de controle TURN:
/// mídia relayed vai ao str0m com destino no endereço relayed; o resto segue
/// o caminho direto normal.
fn feed_buffered(
    rtc: &mut Rtc,
    turn: &TurnSession,
    buffered: &mut Vec<crate::turn::BufferedDatagram>,
    local_socket_addr: SocketAddr,
    primary_local_ip: Option<IpAddr>,
) -> Result<(), RtcError> {
    for (from, bytes) in buffered.drain(..) {
        if from == turn.server_addr() {
            if let Some(media) = turn.handle_incoming(from, &bytes) {
                if let Ok(receive) = Receive::new(
                    Protocol::Udp,
                    media.peer,
                    turn.relayed_addr(),
                    &media.payload,
                ) {
                    rtc.handle_input(Input::Receive(Instant::now(), receive))?;
                }
            }
            continue;
        }
        let dest = normalize_local_dest(local_socket_addr, primary_local_ip, from);
        if let Ok(receive) = Receive::new(Protocol::Udp, from, dest, &bytes) {
            rtc.handle_input(Input::Receive(Instant::now(), receive))?;
        }
    }
    Ok(())
}

/// Envia um `Transmit` do str0m: via TURN quando a origem é o endereço
/// relayed, direto via UDP caso contrário.
/// Nota: as operações de controle (permission/bind/refresh) rodam inline na
/// task da sessão e podem estolá-la por até ~1,5 s em rede adversa; o buffer
/// evita perda de mídia, à custa de picos de latência. Alternativa futura:
/// task de controle dedicada (exige socket compartilhável entre tasks).
async fn send_transmit(
    rtc: &mut Rtc,
    sockets: &PeerSockets,
    turn: &mut Option<TurnSession>,
    transmit: &str0m::net::Transmit,
    local_socket_addr: SocketAddr,
    primary_local_ip: Option<IpAddr>,
) -> Result<(), RtcError> {
    if let Some(session) = turn.as_mut() {
        if session.is_relayed_source(&transmit.source) {
            let mut buffered = Vec::new();
            if let Err(err) = session
                .send_to(
                    sockets.for_turn(session),
                    &transmit.destination,
                    &transmit.contents,
                    &mut buffered,
                )
                .await
            {
                warn!("[rtc] envio via TURN falhou: {err}");
            }
            feed_buffered(
                rtc,
                session,
                &mut buffered,
                local_socket_addr,
                primary_local_ip,
            )?;
            return Ok(());
        }
    }
    if let Err(err) = sockets
        .send_to(&transmit.destination, &transmit.contents)
        .await
    {
        debug!("[rtc] udp send_to {} failed: {err}", transmit.destination);
    }
    Ok(())
}

async fn run_outbound_session(
    local_peer_id: String,
    target_peer_id: String,
    initially_paused: bool,
    ctrl_rx: &mut mpsc::UnboundedReceiver<PeerCtrlCmd>,
    media_rx: &mut mpsc::Receiver<PeerMediaCmd>,
    event_tx: mpsc::Sender<RtcEvent>,
) -> Result<(OutboundExit, bool), RtcError> {
    let mut rtc = build_rtc_instance(Instant::now());
    let (sockets, primary_local_ip, mut turn) = bind_and_add_local_candidates(&mut rtc).await?;
    let local_socket_addr = sockets.addr4;

    let mut change = rtc.sdp_api();
    let video_mid = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
    let audio_mid = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    let Some((offer, pending)) = change.apply() else {
        return Err(RtcError::Sdp("Falha ao criar SDP offer".into()));
    };

    let _ = event_tx
        .send(RtcEvent::OutboundSignal(ClientMessage::Offer {
            target_peer_id: target_peer_id.clone(),
            stream_peer_id: local_peer_id.clone(),
            sdp: SessionDescriptionPayload {
                sdp_type: SdpType::Offer,
                sdp: offer.to_sdp_string(),
            },
        }))
        .await;

    let mut pending_offer: Option<SdpPendingOffer> = Some(pending);
    let mut paused = initially_paused;
    let mut connected_emitted = false;
    let mut video_pt: Option<Pt> = None;
    let mut audio_pt: Option<Pt> = None;
    let mut buf = vec![0_u8; 2048];
    let mut buf6 = vec![0_u8; 2048];
    let mut peer_closed = false;
    let mut disconnected_since: Option<Instant> = None;
    let mut remote_candidate_lines: Vec<String> = Vec::new();
    let mut last_ice_path: Option<IcePathSummary> = None;
    let mut last_outbound_relay = false;

    loop {
        let turn_deadline = turn.as_ref().and_then(|s| s.refresh_deadline());
        let next_timeout = drain_rtc_outputs(
            &mut rtc,
            &sockets,
            &mut turn,
            local_socket_addr,
            primary_local_ip,
            &target_peer_id,
            true,
            &mut connected_emitted,
            &mut None,
            &mut disconnected_since,
            &remote_candidate_lines,
            &mut last_ice_path,
            &mut last_outbound_relay,
            &event_tx,
        )
        .await?;

        drain_turn_tcp(&mut rtc, &mut turn, local_socket_addr, primary_local_ip)?;
        let tcp_notify = turn.as_ref().and_then(|s| s.tcp_notify());

        if !rtc.is_alive() {
            break;
        }

        let sleep_dur = next_timeout
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let sleep = tokio::time::sleep(sleep_dur);
        tokio::pin!(sleep);

        tokio::select! {
            _ = &mut sleep => {
                rtc.handle_input(Input::Timeout(Instant::now()))?;
            }
            _ = async {
                match &tcp_notify {
                    Some(notify) => notify.notified().await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
            recv = recv_peer_datagram(&sockets, &mut buf, &mut buf6) => {
                match recv {
                    Ok((len, source, dest_local)) => {
                        if let Some(session) = turn.as_ref() {
                            if source == session.server_addr() {
                                if let Some(media) = session.handle_incoming(source, &buf[..len]) {
                                    if let Ok(receive) = Receive::new(
                                        Protocol::Udp,
                                        media.peer,
                                        session.relayed_addr(),
                                        &media.payload,
                                    ) {
                                        rtc.handle_input(Input::Receive(Instant::now(), receive))?;
                                    }
                                }
                                continue;
                            }
                        }
                        let dest = dest_local;
                        if let Ok(receive) = Receive::new(Protocol::Udp, source, dest, &buf[..len]) {
                            rtc.handle_input(Input::Receive(Instant::now(), receive))?;
                        }
                    }
                    Err(err) => {
                        debug!("[rtc-outbound] udp recv error: {err}");
                    }
                }
            }
            _ = async {
                if let Some(deadline) = turn_deadline {
                    tokio::time::sleep_until(deadline.into()).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                if let Some(session) = turn.as_mut() {
                    let mut buffered = Vec::new();
                    session
                        .refresh_if_due(sockets.for_turn(session), &mut buffered)
                        .await;
                    feed_buffered(
                        &mut rtc,
                        session,
                        &mut buffered,
                        local_socket_addr,
                        primary_local_ip,
                    )?;
                }
            }
            cmd = ctrl_rx.recv() => {
                match cmd {
                    Some(PeerCtrlCmd::AcceptAnswer(sdp_str)) => {
                        if let Some(pending) = pending_offer.take() {
                            let answer = SdpAnswer::from_sdp_string(&sdp_str)
                                .map_err(|e| RtcError::Sdp(format!("{e:?}")))?;
                            rtc.sdp_api().accept_answer(pending, answer)?;
                            video_pt = find_first_pt(&mut rtc, video_mid, Codec::H264);
                            audio_pt = find_first_pt(&mut rtc, audio_mid, Codec::Opus);
                        }
                    }
                    Some(PeerCtrlCmd::AddRemoteCandidate(cand)) => {
                        let trimmed = cand.candidate.trim().to_owned();
                        if !trimmed.is_empty() {
                            remote_candidate_lines.push(trimmed);
                        }
                        add_remote_candidate_safe(&mut rtc, &cand);
                        // TURN: instala permission proativa para o IP do candidato
                        // remoto, senão o servidor descarta checks/mídia de entrada
                        // até o nosso primeiro envio via relay.
                        if let Some(session) = turn.as_mut() {
                            if let Ok(parsed) = Candidate::from_sdp_string(cand.candidate.trim())
                            {
                                let mut buffered = Vec::new();
                                if let Err(err) = session
                                    .ensure_permission(
                                        sockets.for_turn(session),
                                        parsed.addr().ip(),
                                        &mut buffered,
                                    )
                                    .await
                                {
                                    debug!("[rtc] permission TURN proativa falhou: {err}");
                                }
                                if let Err(err) = feed_buffered(
                                    &mut rtc,
                                    session,
                                    &mut buffered,
                                    local_socket_addr,
                                    primary_local_ip,
                                ) {
                                    debug!("[rtc] feed buffered TURN falhou: {err:?}");
                                }
                            }
                        }
                    }
                    Some(PeerCtrlCmd::SetPaused(p)) => {
                        paused = p;
                    }
                    Some(PeerCtrlCmd::Close) | None => {
                        peer_closed = true;
                        rtc.disconnect();
                        break;
                    }
                }
            }
            media = media_rx.recv() => {
                match media {
                    Some(PeerMediaCmd::SendVideo(frame)) => {
                        if paused || !connected_emitted {
                            continue;
                        }
                        if video_pt.is_none() {
                            video_pt = find_first_pt(&mut rtc, video_mid, Codec::H264);
                        }
                        if let Some(pt) = video_pt {
                            if let Some(writer) = rtc.writer(video_mid) {
                                let rtp_time = MediaTime::from_micros(frame.timestamp_us)
                                    .rebase(Frequency::NINETY_KHZ);
                                if let Err(err) = writer.write(pt, Instant::now(), rtp_time, Arc::clone(&frame.data)) {
                                    debug!("[rtc-outbound] video write error: {err:?}");
                                }
                            }
                        }
                    }
                    Some(PeerMediaCmd::SendAudio(frame)) => {
                        if !connected_emitted {
                            continue;
                        }
                        if audio_pt.is_none() {
                            audio_pt = find_first_pt(&mut rtc, audio_mid, Codec::Opus);
                        }
                        if let Some(pt) = audio_pt {
                            if let Some(writer) = rtc.writer(audio_mid) {
                                let rtp_time = MediaTime::from_micros(frame.timestamp_us)
                                    .rebase(Frequency::FORTY_EIGHT_KHZ);
                                if let Err(err) = writer.write(pt, Instant::now(), rtp_time, Arc::clone(&frame.data)) {
                                    debug!("[rtc-outbound] audio write error: {err:?}");
                                }
                            }
                        }
                    }
                    None => {}
                }
            }
        }
    }

    let exit = if peer_closed {
        OutboundExit::Closed
    } else {
        OutboundExit::Failed
    };
    Ok((exit, connected_emitted))
}

async fn run_inbound_session(
    from_peer_id: String,
    stream_peer_id: String,
    offer_sdp: String,
    mut ctrl_rx: mpsc::UnboundedReceiver<PeerCtrlCmd>,
    event_tx: mpsc::Sender<RtcEvent>,
) -> Result<(), RtcError> {
    let mut rtc = build_rtc_instance(Instant::now());
    let (sockets, primary_local_ip, mut turn) = bind_and_add_local_candidates(&mut rtc).await?;
    let local_socket_addr = sockets.addr4;

    let offer =
        SdpOffer::from_sdp_string(&offer_sdp).map_err(|e| RtcError::Sdp(format!("{e:?}")))?;
    let answer = rtc.sdp_api().accept_offer(offer)?;

    let _ = event_tx
        .send(RtcEvent::OutboundSignal(ClientMessage::Answer {
            target_peer_id: from_peer_id,
            stream_peer_id: stream_peer_id.clone(),
            sdp: SessionDescriptionPayload {
                sdp_type: SdpType::Answer,
                sdp: answer.to_sdp_string(),
            },
        }))
        .await;

    let mut connected_emitted = false;
    let mut stats_tracker = Some(InboundStatsTracker::default());
    let mut buf = vec![0_u8; 2048];
    let mut buf6 = vec![0_u8; 2048];
    let mut disconnected_since: Option<Instant> = None;
    let mut remote_candidate_lines: Vec<String> = Vec::new();
    let mut last_ice_path: Option<IcePathSummary> = None;
    let mut last_outbound_relay = false;

    loop {
        let turn_deadline = turn.as_ref().and_then(|s| s.refresh_deadline());
        let next_timeout = drain_rtc_outputs(
            &mut rtc,
            &sockets,
            &mut turn,
            local_socket_addr,
            primary_local_ip,
            &stream_peer_id,
            false,
            &mut connected_emitted,
            &mut stats_tracker,
            &mut disconnected_since,
            &remote_candidate_lines,
            &mut last_ice_path,
            &mut last_outbound_relay,
            &event_tx,
        )
        .await?;

        drain_turn_tcp(&mut rtc, &mut turn, local_socket_addr, primary_local_ip)?;
        let tcp_notify = turn.as_ref().and_then(|s| s.tcp_notify());

        if !rtc.is_alive() {
            break;
        }

        let sleep_dur = next_timeout
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let sleep = tokio::time::sleep(sleep_dur);
        tokio::pin!(sleep);

        tokio::select! {
            _ = &mut sleep => {
                rtc.handle_input(Input::Timeout(Instant::now()))?;
            }
            _ = async {
                match &tcp_notify {
                    Some(notify) => notify.notified().await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
            recv = recv_peer_datagram(&sockets, &mut buf, &mut buf6) => {
                match recv {
                    Ok((len, source, dest_local)) => {
                        if let Some(session) = turn.as_ref() {
                            if source == session.server_addr() {
                                if let Some(media) = session.handle_incoming(source, &buf[..len]) {
                                    if let Ok(receive) = Receive::new(
                                        Protocol::Udp,
                                        media.peer,
                                        session.relayed_addr(),
                                        &media.payload,
                                    ) {
                                        rtc.handle_input(Input::Receive(Instant::now(), receive))?;
                                    }
                                }
                                continue;
                            }
                        }
                        let dest = dest_local;
                        if let Ok(receive) = Receive::new(Protocol::Udp, source, dest, &buf[..len]) {
                            rtc.handle_input(Input::Receive(Instant::now(), receive))?;
                        }
                    }
                    Err(err) => {
                        debug!("[rtc-inbound] udp recv error: {err}");
                    }
                }
            }
            _ = async {
                if let Some(deadline) = turn_deadline {
                    tokio::time::sleep_until(deadline.into()).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                if let Some(session) = turn.as_mut() {
                    let mut buffered = Vec::new();
                    session
                        .refresh_if_due(sockets.for_turn(session), &mut buffered)
                        .await;
                    feed_buffered(
                        &mut rtc,
                        session,
                        &mut buffered,
                        local_socket_addr,
                        primary_local_ip,
                    )?;
                }
            }
            cmd = ctrl_rx.recv() => {
                match cmd {
                    Some(PeerCtrlCmd::AddRemoteCandidate(cand)) => {
                        let trimmed = cand.candidate.trim().to_owned();
                        if !trimmed.is_empty() {
                            remote_candidate_lines.push(trimmed);
                        }
                        add_remote_candidate_safe(&mut rtc, &cand);
                        if let Some(session) = turn.as_mut() {
                            if let Ok(parsed) = Candidate::from_sdp_string(cand.candidate.trim())
                            {
                                let mut buffered = Vec::new();
                                if let Err(err) = session
                                    .ensure_permission(
                                        sockets.for_turn(session),
                                        parsed.addr().ip(),
                                        &mut buffered,
                                    )
                                    .await
                                {
                                    debug!("[rtc] permission TURN proativa falhou: {err}");
                                }
                                if let Err(err) = feed_buffered(
                                    &mut rtc,
                                    session,
                                    &mut buffered,
                                    local_socket_addr,
                                    primary_local_ip,
                                ) {
                                    debug!("[rtc] feed buffered TURN falhou: {err:?}");
                                }
                            }
                        }
                    }
                    Some(PeerCtrlCmd::Close) | None => {
                        rtc.disconnect();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    if connected_emitted {
        let _ = event_tx
            .send(RtcEvent::PeerDisconnected {
                peer_id: stream_peer_id,
                outbound: false,
            })
            .await;
    }

    Ok(())
}

#[derive(Default)]
struct InboundStatsTracker {
    last_bytes: u64,
    last_frames: u64,
    last_at: Option<Instant>,
    video_frames_since_stats: u64,
    last_keyframe_req: Option<Instant>,
    video_mid: Option<Mid>,
}

#[allow(clippy::too_many_arguments)]
async fn drain_rtc_outputs(
    rtc: &mut Rtc,
    socket: &PeerSockets,
    turn: &mut Option<TurnSession>,
    local_socket_addr: SocketAddr,
    primary_local_ip: Option<IpAddr>,
    peer_id: &str,
    outbound: bool,
    connected_emitted: &mut bool,
    stats_tracker: &mut Option<InboundStatsTracker>,
    disconnected_since: &mut Option<Instant>,
    remote_candidate_lines: &[String],
    last_ice_path: &mut Option<IcePathSummary>,
    last_outbound_relay: &mut bool,
    event_tx: &mpsc::Sender<RtcEvent>,
) -> Result<Instant, RtcError> {
    loop {
        // O evento `Disconnected` do ICE é emitido uma única vez; sem esta
        // checagem a graça nunca expira e a sessão morta fica viva para sempre.
        if disconnected_since.is_some_and(|since| since.elapsed() >= ICE_DISCONNECTED_GRACE) {
            debug!("[rtc] ICE desconectado além da graça para {peer_id}; encerrando sessão");
            rtc.disconnect();
            return Ok(Instant::now());
        }
        match rtc.poll_output()? {
            Output::Timeout(t) => {
                // Acorda no máximo na expiração da graça para reavaliar acima.
                if let Some(since) = *disconnected_since {
                    return Ok(t.min(since + ICE_DISCONNECTED_GRACE));
                }
                return Ok(t);
            }
            Output::Transmit(transmit) => {
                send_transmit(
                    &mut *rtc,
                    socket,
                    &mut *turn,
                    &transmit,
                    local_socket_addr,
                    primary_local_ip,
                )
                .await?;
            }
            Output::Event(ev) => match ev {
                Event::Connected => {
                    *disconnected_since = None;
                    if !*connected_emitted {
                        *connected_emitted = true;
                        let _ = event_tx
                            .send(RtcEvent::PeerConnected {
                                peer_id: peer_id.to_owned(),
                                outbound,
                            })
                            .await;
                    }
                }
                Event::IceConnectionStateChange(
                    IceConnectionState::Connected | IceConnectionState::Completed,
                ) => {
                    *disconnected_since = None;
                }
                Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                    // Transitório no str0m/Chromium: só declara a sessão morta
                    // após a graça (checada no topo do loop), senão um
                    // consentimento expirado mataria uma conexão recuperável.
                    // O wrapper outbound reinicia daqui.
                    if disconnected_since.is_none() {
                        *disconnected_since = Some(Instant::now());
                    }
                }
                Event::KeyframeRequest(_) => {
                    let _ = event_tx.try_send(RtcEvent::KeyframeRequested);
                }
                Event::MediaAdded(added) => {
                    if !outbound && added.kind == MediaKind::Video {
                        if let Some(tracker) = stats_tracker.as_mut() {
                            tracker.video_mid = Some(added.mid);
                        }
                    }
                }
                Event::MediaData(data) => {
                    let is_video = data.params.spec().codec.is_video();
                    if is_video {
                        if !data.contiguous {
                            request_inbound_keyframe_throttled(
                                rtc,
                                stats_tracker.as_mut(),
                                data.mid,
                                data.rid,
                            );
                        }
                        if let Some(tracker) = stats_tracker.as_mut() {
                            tracker.video_frames_since_stats += 1;
                            tracker.video_mid = Some(data.mid);
                        }
                        let frame = EncodedVideoFrame {
                            timestamp_us: data.time.as_micros(),
                            is_keyframe: data.is_keyframe(),
                            data: data.data,
                        };
                        let _ = event_tx.try_send(RtcEvent::InboundVideo {
                            peer_id: peer_id.to_owned(),
                            frame,
                        });
                    } else {
                        let frame = EncodedAudioFrame {
                            timestamp_us: data.time.as_micros(),
                            data: data.data,
                        };
                        let _ = event_tx.try_send(RtcEvent::InboundAudio {
                            peer_id: peer_id.to_owned(),
                            frame,
                        });
                    }
                }
                Event::PeerStats(stats) => {
                    if let Some(pair) = &stats.selected_candidate_pair {
                        let summary = summarize_selected_pair(
                            pair,
                            turn.as_ref().map(|s| s.relayed_addr()),
                            remote_candidate_lines,
                        );
                        if pair_changed(last_ice_path.as_ref(), &summary) {
                            info!(
                                "[rtc] ICE selecionado peer={peer_id} outbound={outbound} local={} remote={} transport={} {}↔{}",
                                summary.local_kind,
                                summary.remote_kind,
                                summary.transport,
                                summary.local_addr,
                                summary.remote_addr
                            );
                            *last_ice_path = Some(summary.clone());
                            let _ = event_tx.try_send(RtcEvent::IcePathSelected {
                                peer_id: peer_id.to_owned(),
                                outbound,
                                local_kind: summary.local_kind.to_owned(),
                                remote_kind: summary.remote_kind.to_owned(),
                                transport: summary.transport.to_owned(),
                                via_relay: summary.uses_turn_relay(),
                            });
                        }
                        if outbound {
                            let relay = summary.uses_turn_relay();
                            if *last_outbound_relay != relay {
                                *last_outbound_relay = relay;
                                if relay {
                                    info!(
                                        "[rtc] throttling: relay TURN ativo para peer={peer_id}; teto de bitrate aplicado"
                                    );
                                } else {
                                    info!(
                                        "[rtc] throttling: caminho direto restaurado para peer={peer_id}; bitrate normal"
                                    );
                                }
                                let _ = event_tx.try_send(RtcEvent::OutboundRelayPath {
                                    peer_id: peer_id.to_owned(),
                                    active: relay,
                                });
                            }
                        }
                    }
                }
                Event::MediaIngressStats(ingress) => {
                    if let Some(tracker) = stats_tracker.as_mut() {
                        if tracker.video_mid == Some(ingress.mid) {
                            let now = ingress.timestamp;
                            let (kbps, fps) = if let Some(prev_at) = tracker.last_at {
                                let dt = now
                                    .saturating_duration_since(prev_at)
                                    .as_secs_f64()
                                    .max(0.001);
                                let dbytes = ingress.bytes.saturating_sub(tracker.last_bytes);
                                let kbps = ((dbytes as f64) * 8.0 / dt / 1000.0).round() as u32;
                                let fps =
                                    ((tracker.video_frames_since_stats as f64) / dt).round() as u32;
                                (kbps, fps)
                            } else {
                                (0, 0)
                            };
                            tracker.last_bytes = ingress.bytes;
                            tracker.last_frames += tracker.video_frames_since_stats;
                            tracker.video_frames_since_stats = 0;
                            tracker.last_at = Some(now);

                            let _ = event_tx.try_send(RtcEvent::InboundStats {
                                peer_id: peer_id.to_owned(),
                                stats: InboundVideoStats {
                                    kbps,
                                    fps,
                                    width: 0,
                                    height: 0,
                                    loss_pct: ingress.loss.unwrap_or(0.0) * 100.0,
                                    jitter_ms: ingress.jitter / 90,
                                },
                            });
                        }
                    }
                }
                _ => {}
            },
        }
    }
}

fn request_inbound_keyframe_throttled(
    rtc: &mut Rtc,
    tracker: Option<&mut InboundStatsTracker>,
    mid: Mid,
    rid: Option<Rid>,
) {
    if let Some(t) = tracker {
        if t.last_keyframe_req
            .is_some_and(|last| last.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        t.last_keyframe_req = Some(Instant::now());
    }
    if let Some(mut writer) = rtc.writer(mid) {
        let _ = writer.request_keyframe(rid, KeyframeRequestKind::Pli);
    }
}

fn find_first_pt(rtc: &mut Rtc, mid: Mid, codec: Codec) -> Option<Pt> {
    rtc.writer(mid).and_then(|w| {
        w.payload_params()
            .find(|p| p.spec().codec == codec)
            .map(|p| p.pt())
    })
}

fn add_remote_candidate_safe(rtc: &mut Rtc, payload: &IceCandidatePayload) {
    let trimmed = payload.candidate.trim();
    if trimmed.is_empty() {
        return;
    }
    match Candidate::from_sdp_string(trimmed) {
        Ok(candidate) => {
            rtc.add_remote_candidate(candidate);
        }
        Err(err) => {
            // Navegadores ofuscam o IP local com hostnames mDNS `.local`; o
            // candidato não é resolvível pelo str0m e não é erro de protocolo
            // (o caminho real vem de srflx/relay ou de peer-reflexive).
            let mdns_host = trimmed
                .split_whitespace()
                .nth(4)
                .is_some_and(|addr| addr.ends_with(".local"));
            if mdns_host {
                debug!("[rtc] candidato mDNS do navegador ignorado: {err:?}");
            } else {
                warn!("[rtc] ignoring malformed remote ICE candidate: {err:?}");
            }
        }
    }
}

fn normalize_local_dest(
    bound: SocketAddr,
    primary_ip: Option<IpAddr>,
    source: SocketAddr,
) -> SocketAddr {
    if !bound.ip().is_unspecified() {
        return bound;
    }
    // O agente ICE descarta Binding Requests cujo destino não seja igual ao
    // endereço de um candidato local; `[::]:porta`/`0.0.0.0:porta` nunca casam.
    let loopback = if bound.is_ipv6() {
        IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    };
    if source.ip().is_loopback() {
        SocketAddr::new(loopback, bound.port())
    } else {
        let ip = primary_ip
            .filter(|ip| ip.is_ipv6() == bound.is_ipv6())
            .unwrap_or(loopback);
        SocketAddr::new(ip, bound.port())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peer_sockets_recv_v6_and_v4_on_loopback() {
        let sockets = PeerSockets::bind().await.expect("bind");
        let mut buf = vec![0u8; 64];
        let mut buf6 = vec![0u8; 64];

        // IPv4: envia de um socket temporário ao addr4 e recebe via recv_peer_datagram.
        let sender4 = UdpSocket::bind("127.0.0.1:0").await.expect("sender4");
        sender4
            .send_to(
                b"v4-ok",
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), sockets.addr4.port()),
            )
            .await
            .expect("send4");
        let (len, from, dest) = tokio::time::timeout(
            Duration::from_secs(2),
            recv_peer_datagram(&sockets, &mut buf, &mut buf6),
        )
        .await
        .expect("recv4 não estourou")
        .expect("recv4");
        assert_eq!(&buf[..len], b"v4-ok");
        assert!(from.is_ipv4());
        assert_eq!(
            dest,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), sockets.addr4.port())
        );

        // IPv6: idem no socket v6, quando disponível.
        if let Some(addr6) = sockets.addr6 {
            // Envia ao addr6 escutado a partir de um socket v6 cliente.
            let client6 = UdpSocket::bind("[::1]:0").await.expect("client6");
            client6
                .send_to(
                    b"v6-ok",
                    SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), addr6.port()),
                )
                .await
                .expect("send6");
            let (len, from, dest) = tokio::time::timeout(
                Duration::from_secs(2),
                recv_peer_datagram(&sockets, &mut buf, &mut buf6),
            )
            .await
            .expect("recv6 não estourou")
            .expect("recv6");
            assert_eq!(&buf[..len], b"v6-ok");
            assert!(from.is_ipv6());
            // Origem loopback sem IP primário: destino normalizado para ::1,
            // nunca o `[::]:porta` do bind (não casa com nenhum candidato ICE).
            assert_eq!(
                dest,
                SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), addr6.port())
            );
        }
    }

    #[test]
    fn normalize_local_dest_ipv6_uses_primary_ip() {
        let bound: SocketAddr = "[::]:5000".parse().expect("bound v6");
        let primary: IpAddr = "2001:db8::1".parse().expect("primary v6");
        let remote: SocketAddr = "[2001:db8::2]:9000".parse().expect("remote v6");
        assert_eq!(
            normalize_local_dest(bound, Some(primary), remote),
            "[2001:db8::1]:5000".parse::<SocketAddr>().expect("dest v6")
        );

        let loopback: SocketAddr = "[::1]:9000".parse().expect("loopback v6");
        assert_eq!(
            normalize_local_dest(bound, Some(primary), loopback),
            "[::1]:5000"
                .parse::<SocketAddr>()
                .expect("dest loopback v6")
        );

        assert_eq!(
            normalize_local_dest(bound, None, remote),
            "[::1]:5000"
                .parse::<SocketAddr>()
                .expect("dest sem primário v6")
        );

        // Endereço já específico não é alterado.
        let specific: SocketAddr = "[2001:db8::9]:5000".parse().expect("specific v6");
        assert_eq!(
            normalize_local_dest(specific, Some(primary), remote),
            specific
        );
    }

    #[tokio::test]
    async fn ice_disconnected_grace_expiry_disconnects_session() {
        let sockets = PeerSockets::bind().await.expect("bind");
        let mut rtc = build_rtc_instance(Instant::now());
        let (event_tx, _event_rx) = mpsc::channel(8);
        let mut turn = None;
        let mut connected_emitted = false;
        let mut disconnected_since =
            Some(Instant::now() - (ICE_DISCONNECTED_GRACE + Duration::from_secs(1)));
        let mut last_ice_path = None;
        let mut last_outbound_relay = false;
        let _ = drain_rtc_outputs(
            &mut rtc,
            &sockets,
            &mut turn,
            sockets.addr4,
            None,
            "peer-teste",
            true,
            &mut connected_emitted,
            &mut None,
            &mut disconnected_since,
            &[],
            &mut last_ice_path,
            &mut last_outbound_relay,
            &event_tx,
        )
        .await
        .expect("drain");
        assert!(!rtc.is_alive());
    }
}
