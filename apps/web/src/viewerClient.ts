import {
  PROTOCOL_VERSION,
  normalizeRoomCode,
  parseServerMessage,
  sanitizeDisplayName,
  type ClientMessage,
  type PeerInfo,
  type ServerMessage,
} from '@p2p/shared';

export interface IceServerLike {
  urls: string | string[];
  username?: string;
  credential?: string;
}

export interface SessionDescriptionLike {
  type: string;
  sdp?: string;
}

export interface IceCandidateLike {
  candidate: string;
  sdpMid?: string | null;
  sdpMLineIndex?: number | null;
}

export interface TrackEventLike {
  track: unknown;
  streams: unknown[];
}

export interface PeerConnectionLike {
  localDescription?: SessionDescriptionLike | null;
  connectionState?: string;
  iceConnectionState?: string;
  onicecandidate?: ((event: { candidate: IceCandidateLike | null }) => void) | null;
  ontrack?: ((event: TrackEventLike) => void) | null;
  onconnectionstatechange?: (() => void) | null;
  oniceconnectionstatechange?: (() => void) | null;
  setRemoteDescription(description: SessionDescriptionLike): Promise<void>;
  createAnswer(): Promise<SessionDescriptionLike>;
  setLocalDescription(description: SessionDescriptionLike): Promise<void>;
  addIceCandidate(candidate: IceCandidateLike): Promise<void>;
  close(): void;
}

export interface SocketLike {
  readyState?: number;
  send(data: string): void;
  close(): void;
  onopen: (() => void) | null;
  onclose: (() => void) | null;
  onerror: (() => void) | null;
  onmessage: ((event: { data: string }) => void) | null;
}

export interface JoinParams {
  roomCode: string;
  displayName?: string;
  password?: string;
}

export interface InboundStream {
  peerId: string;
  streamPeerId: string;
  trackEvent: TrackEventLike;
}

export type ViewerStatus = 'connecting' | 'connected' | 'disconnected' | 'error' | 'left';

/** Detalhe de reconexão para a UI explicar a espera (ex.: servidor free acordando). */
export interface ViewerStatusDetail {
  attempt: number;
  nextRetryMs?: number;
}

export interface ViewerClientOptions {
  url: string;
  iceServers: IceServerLike[];
  createSocket: (url: string) => SocketLike;
  createPeerConnection: (iceServers: IceServerLike[]) => PeerConnectionLike;
  onStatus?: (status: ViewerStatus, detail?: ViewerStatusDetail) => void;
  onError?: (code: string, message: string) => void;
  onPeers?: (peers: PeerInfo[]) => void;
  onStream?: (stream: InboundStream) => void;
  onStreamEnded?: (peerId: string, streamPeerId: string) => void;
  reconnect?: boolean;
  reconnectDelayMs?: number;
  /** Timeout para open + room-joined (0 desliga). Padrão: 20 s. */
  connectTimeoutMs?: number;
  /** Keepalive de sinalização (0 desliga). Padrão: 240 s, como o desktop. */
  keepaliveIntervalMs?: number;
}

interface InboundEntry {
  fromPeerId: string;
  streamPeerId: string;
  pc: PeerConnectionLike;
  remoteDescriptionSet: boolean;
  pendingIce: IceCandidateLike[];
  queue: Promise<void>;
}

/** Erros de sala que não se resolvem reconectando: repetir só geraria ruído. */
const FATAL_ERROR_CODES = new Set([
  'ROOM_ENDED',
  'ROOM_FULL',
  'INVALID_PASSWORD',
  'UNSUPPORTED_PROTOCOL',
]);

const WS_OPEN = 1;

/** Teto da fila de ICE que chega antes do offer (evita crescimento sem limite). */
const MAX_EARLY_ICE_CANDIDATES = 64;

/**
 * Cliente de recepção (somente assistir) sobre o protocolo de sinalização do
 * Salinha. Quem transmite oferece (H.264+Opus); este cliente sempre responde,
 * faz trickle de ICE dos dois lados e pausa via `receiver-state` quando a
 * página é escondida — espelhando o `PeerManager` Rust (`salinha-rtc`).
 */
export class ViewerClient {
  private readonly options: ViewerClientOptions;
  private socket: SocketLike | null = null;
  private joinParams: JoinParams | null = null;
  private localPeerId: string | null = null;
  private peers = new Map<string, PeerInfo>();
  private inbound = new Map<string, InboundEntry>();
  /** ICE que chegou antes do offer/remoteDescription, por streamPeerId. */
  private earlyIce = new Map<string, IceCandidateLike[]>();
  private intentionalClose = false;
  private fatalError = false;
  private roomJoined = false;
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private connectTimer: ReturnType<typeof setTimeout> | null = null;
  private keepaliveTimer: ReturnType<typeof setInterval> | null = null;

  constructor(options: ViewerClientOptions) {
    this.options = options;
  }

  connect(params: JoinParams): void {
    this.intentionalClose = false;
    this.fatalError = false;
    this.roomJoined = false;
    this.reconnectAttempt = 0;
    this.clearConnectTimer();
    this.joinParams = {
      roomCode: normalizeRoomCode(params.roomCode),
      displayName: params.displayName,
      password: params.password && params.password.length > 0 ? params.password : undefined,
    };
    this.clearReconnectTimer();
    this.options.onStatus?.('connecting');
    this.openSocket();
  }

  disconnect(): void {
    this.intentionalClose = true;
    this.clearReconnectTimer();
    this.clearConnectTimer();
    this.stopKeepalive();
    if (this.joinParams && this.isSocketOpen()) {
      this.send({ type: 'leave-room' });
    }
    this.closeAllInbound(true);
    this.peers.clear();
    this.earlyIce.clear();
    this.localPeerId = null;
    this.roomJoined = false;
    this.joinParams = null;
    const socket = this.socket;
    this.socket = null;
    socket?.close();
    this.options.onPeers?.([]);
    this.options.onStatus?.('left');
  }

  /** Pede ao transmissor para parar (ou retomar) o envio desta transmissão. */
  setReceiving(streamPeerId: string, receiving: boolean): void {
    this.send({
      type: 'receiver-state',
      targetPeerId: streamPeerId,
      streamPeerId,
      receiving,
    });
  }

  getPeerList(): PeerInfo[] {
    return [...this.peers.values()];
  }

  private openSocket(): void {
    let socket: SocketLike;
    try {
      socket = this.options.createSocket(this.options.url);
    } catch {
      // Ex.: URL aceita pela validação parcial mas rejeitada pelo construtor.
      this.fatalError = true;
      this.options.onError?.(
        'INVALID_SIGNALING_URL',
        'Não foi possível abrir a conexão com esse endereço de sinalização.',
      );
      this.options.onStatus?.('error');
      return;
    }
    this.socket = socket;
    this.startConnectWatchdog(socket);
    socket.onopen = () => {
      if (this.socket !== socket || !this.joinParams) return;
      const displayName = sanitizeDisplayName(this.joinParams.displayName);
      this.send({
        type: 'join-room',
        roomCode: this.joinParams.roomCode,
        ...(displayName ? { displayName } : {}),
        ...(this.joinParams.password ? { password: this.joinParams.password } : {}),
        protocolVersion: PROTOCOL_VERSION,
      });
      this.startKeepalive();
    };
    socket.onmessage = (event) => {
      if (this.socket !== socket) return;
      this.handleRaw(event.data);
    };
    socket.onclose = () => {
      if (this.socket !== socket) return;
      this.socket = null;
      this.clearConnectTimer();
      this.roomJoined = false;
      this.stopKeepalive();
      this.earlyIce.clear();
      this.localPeerId = null;
      if (!this.intentionalClose && !this.fatalError) {
        // Status antes de encerrar as mídias: a UI pode segurar os tiles
        // como placeholder durante a reconexão em vez de apagá-los na hora.
        this.scheduleReconnect();
      } else if (this.fatalError && !this.intentionalClose) {
        this.options.onStatus?.('error');
      }
      this.peers.clear();
      this.closeAllInbound(true);
      this.options.onPeers?.([]);
    };
    socket.onerror = () => {
      // O evento 'close' em seguida conduz o estado (reconexão/erro).
    };
  }

  /**
   * Reconexão imediata quando chamado de fora (voltar pra aba, rede voltou).
   * Não faz nada se já houver socket, após erro fatal ou saída explícita.
   */
  reconnectNow(): void {
    if (this.intentionalClose || this.fatalError || !this.joinParams || this.socket) return;
    this.clearReconnectTimer();
    this.options.onStatus?.('connecting', { attempt: this.reconnectAttempt + 1 });
    this.openSocket();
  }

  private scheduleReconnect(): void {
    if (this.intentionalClose || this.fatalError || !this.joinParams) return;
    if (this.options.reconnect === false) {
      this.options.onStatus?.('disconnected');
      return;
    }
    this.clearReconnectTimer();
    const attempt = this.reconnectAttempt;
    this.reconnectAttempt += 1;
    // Backoff exponencial 2s→30s com jitter; reset em room-joined. Sem ele,
    // um servidor fora do ar vira ~1.800 tentativas/hora por aba aberta.
    const base =
      this.options.reconnectDelayMs ?? Math.min(30_000, 2_000 * 2 ** Math.min(attempt, 4));
    const delay = Math.round(base + Math.random() * 250);
    this.options.onStatus?.('disconnected', { attempt: attempt + 1, nextRetryMs: delay });
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (this.intentionalClose || this.fatalError || !this.joinParams) return;
      this.options.onStatus?.('connecting', { attempt: attempt + 1 });
      this.openSocket();
    }, delay);
  }

  /** Se open+join não completarem no prazo, fecha e entra na reconexão com backoff. */
  private startConnectWatchdog(socket: SocketLike): void {
    this.clearConnectTimer();
    const timeoutMs = this.options.connectTimeoutMs ?? 20_000;
    if (timeoutMs <= 0) return;
    this.connectTimer = setTimeout(() => {
      this.connectTimer = null;
      if (this.socket !== socket || this.roomJoined) return;
      socket.close();
    }, timeoutMs);
  }

  private clearConnectTimer(): void {
    if (this.connectTimer !== null) {
      clearTimeout(this.connectTimer);
      this.connectTimer = null;
    }
  }

  /**
   * Mantém provedores free-tier acordados: o servidor derruba o serviço após
   * ~15 min sem mensagens de entrada. Reenviar o stream-state atual (o
   * servidor ignora se não mudou) mantém a conexão viva enquanto na sala —
   * mesmo mecanismo do desktop (240 s).
   */
  private startKeepalive(): void {
    this.stopKeepalive();
    const intervalMs = this.options.keepaliveIntervalMs ?? 240_000;
    if (intervalMs <= 0) return;
    this.keepaliveTimer = setInterval(() => {
      this.send({ type: 'stream-state', isStreaming: false });
    }, intervalMs);
  }

  private stopKeepalive(): void {
    if (this.keepaliveTimer !== null) {
      clearInterval(this.keepaliveTimer);
      this.keepaliveTimer = null;
    }
  }

  /** A entrada continua sendo a negociação vigente para este stream? */
  private isCurrent(entry: InboundEntry): boolean {
    return this.inbound.get(entry.streamPeerId) === entry;
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private handleRaw(raw: string): void {
    const msg = parseServerMessage(raw);
    if (!msg) return;
    switch (msg.type) {
      case 'room-joined': {
        this.roomJoined = true;
        this.reconnectAttempt = 0;
        this.clearConnectTimer();
        this.localPeerId = msg.peerId;
        this.peers = new Map(msg.peers.map((peer) => [peer.peerId, peer]));
        this.options.onPeers?.(this.getPeerList());
        this.options.onStatus?.('connected');
        break;
      }
      case 'peer-joined': {
        this.peers.set(msg.peer.peerId, msg.peer);
        this.options.onPeers?.(this.getPeerList());
        break;
      }
      case 'peer-left': {
        this.peers.delete(msg.peerId);
        this.closeInboundForPeer(msg.peerId);
        this.options.onPeers?.(this.getPeerList());
        break;
      }
      case 'peer-stream-state': {
        const peer = this.peers.get(msg.peerId);
        if (peer) {
          peer.isStreaming = msg.isStreaming;
          this.options.onPeers?.(this.getPeerList());
        }
        if (!msg.isStreaming) this.closeInboundForPeer(msg.peerId);
        break;
      }
      case 'offer': {
        this.handleOffer(msg);
        break;
      }
      case 'ice-candidate': {
        this.handleRemoteIce(msg);
        break;
      }
      case 'error': {
        this.options.onError?.(msg.code, msg.message);
        if (FATAL_ERROR_CODES.has(msg.code) || !this.roomJoined) {
          // Terminal (código fatal) ou erro antes de entrar na sala: devolve
          // o controle pra UI em vez de deixar o form travado em "Conectando…".
          this.fatalError = true;
          this.stopKeepalive();
          this.clearConnectTimer();
          this.options.onStatus?.('error');
          const socket = this.socket;
          this.socket = null;
          this.peers.clear();
          this.closeAllInbound(true);
          this.options.onPeers?.([]);
          socket?.close();
        }
        break;
      }
      default:
        // answer/receiver-state não se aplicam a um cliente que só assiste.
        break;
    }
  }

  private handleOffer(msg: Extract<ServerMessage, { type: 'offer' }>): void {
    // Paridade com o PeerManager Rust: só aceita stream do próprio peer.
    if (msg.streamPeerId !== msg.fromPeerId) return;

    const key = msg.streamPeerId;
    const previous = this.inbound.get(key);
    if (previous) this.closeInbound(previous, false);

    const pc = this.options.createPeerConnection(this.options.iceServers);
    const entry: InboundEntry = {
      fromPeerId: msg.fromPeerId,
      streamPeerId: msg.streamPeerId,
      pc,
      remoteDescriptionSet: false,
      pendingIce: [],
      queue: Promise.resolve(),
    };
    const early = this.earlyIce.get(key);
    if (early) {
      entry.pendingIce.push(...early);
      this.earlyIce.delete(key);
    }
    this.inbound.set(key, entry);

    pc.onicecandidate = (event) => {
      if (!this.isCurrent(entry)) return;
      const candidate = event.candidate;
      if (!candidate?.candidate) return;
      this.send({
        type: 'ice-candidate',
        targetPeerId: msg.fromPeerId,
        streamPeerId: msg.streamPeerId,
        candidate: {
          candidate: candidate.candidate,
          sdpMid: candidate.sdpMid ?? undefined,
          sdpMLineIndex: candidate.sdpMLineIndex ?? undefined,
        },
      });
    };
    pc.ontrack = (event) => {
      if (!this.isCurrent(entry)) return;
      this.options.onStream?.({
        peerId: msg.fromPeerId,
        streamPeerId: msg.streamPeerId,
        trackEvent: event,
      });
    };
    const failMedia = (): void => {
      if (!this.isCurrent(entry)) return;
      this.options.onError?.(
        'MEDIA_FAILED',
        'A conexão de vídeo falhou (a rede bloqueou o P2P). Tente outra rede (ex.: outro Wi-Fi/4G) ou sair e entrar de novo.',
      );
      this.closeInbound(entry, true);
    };
    pc.onconnectionstatechange = () => {
      if (pc.connectionState === 'failed') failMedia();
    };
    pc.oniceconnectionstatechange = () => {
      if (pc.iceConnectionState === 'failed') failMedia();
    };

    entry.queue = entry.queue
      .then(async () => {
        // Uma segunda oferta pode ter substituído esta negociação enquanto
        // aguardávamos: continuações obsoletas não emitem sinais nem callbacks.
        await pc.setRemoteDescription({ type: 'offer', sdp: msg.sdp.sdp });
        if (!this.isCurrent(entry)) return;
        entry.remoteDescriptionSet = true;
        for (const candidate of entry.pendingIce.splice(0)) {
          await pc.addIceCandidate(candidate);
        }
        if (!this.isCurrent(entry)) return;
        const answer = await pc.createAnswer();
        if (!this.isCurrent(entry)) return;
        await pc.setLocalDescription(answer);
        if (!this.isCurrent(entry)) return;
        const sdp = pc.localDescription?.sdp ?? answer.sdp;
        if (!sdp) throw new Error('Resposta SDP vazia');
        this.send({
          type: 'answer',
          targetPeerId: msg.fromPeerId,
          streamPeerId: msg.streamPeerId,
          sdp: { type: 'answer', sdp },
        });
      })
      .catch((err: unknown) => {
        if (!this.isCurrent(entry)) return;
        const detail = err instanceof Error ? err.message : String(err);
        this.options.onError?.('WEBRTC_NEGOTIATION', `Falha ao atender a transmissão: ${detail}`);
        this.closeInbound(entry, true);
      });
  }

  private handleRemoteIce(msg: Extract<ServerMessage, { type: 'ice-candidate' }>): void {
    // Candidatos da nossa sessão inbound chegam com streamPeerId == remetente.
    if (msg.streamPeerId !== msg.fromPeerId) return;
    const candidate: IceCandidateLike = {
      candidate: msg.candidate.candidate,
      sdpMid: msg.candidate.sdpMid,
      sdpMLineIndex: msg.candidate.sdpMLineIndex,
    };
    const entry = this.inbound.get(msg.streamPeerId);
    if (!entry) {
      const queued = this.earlyIce.get(msg.streamPeerId) ?? [];
      if (queued.length < MAX_EARLY_ICE_CANDIDATES) {
        queued.push(candidate);
        this.earlyIce.set(msg.streamPeerId, queued);
      }
      return;
    }
    entry.queue = entry.queue
      .then(async () => {
        if (!this.isCurrent(entry)) return;
        if (entry.remoteDescriptionSet) {
          await entry.pc.addIceCandidate(candidate);
        } else {
          entry.pendingIce.push(candidate);
        }
      })
      .catch(() => {
        // Candidato inválido/rejeitado pelo browser não derruba a sessão.
      });
  }

  private closeInboundForPeer(peerId: string): void {
    this.earlyIce.delete(peerId);
    for (const entry of [...this.inbound.values()]) {
      if (entry.fromPeerId === peerId) this.closeInbound(entry, true);
    }
  }

  private closeAllInbound(notify: boolean): void {
    for (const entry of [...this.inbound.values()]) {
      this.closeInbound(entry, notify);
    }
  }

  private closeInbound(entry: InboundEntry, notify: boolean): void {
    const wasCurrent = this.isCurrent(entry);
    if (wasCurrent) {
      this.inbound.delete(entry.streamPeerId);
    }
    try {
      entry.pc.close();
    } catch {
      // PeerConnection já encerrada.
    }
    // Só a negociação vigente encerra o stream da UI; uma substituída, não.
    if (notify && wasCurrent) {
      this.options.onStreamEnded?.(entry.fromPeerId, entry.streamPeerId);
    }
  }

  private isSocketOpen(): boolean {
    return (
      this.socket !== null &&
      (this.socket.readyState === undefined || this.socket.readyState === WS_OPEN)
    );
  }

  private send(msg: ClientMessage): void {
    if (!this.isSocketOpen()) return;
    try {
      this.socket?.send(JSON.stringify(msg));
    } catch {
      // Socket fechando no meio do envio; o fluxo de close conduz a reconexão.
    }
  }
}
