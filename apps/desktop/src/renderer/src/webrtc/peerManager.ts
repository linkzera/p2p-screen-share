import type { IceCandidatePayload, SessionDescriptionPayload } from '@p2p/shared';
import type { QualityPreset } from '../audio/mediaCapture';
import type { SignalingClient } from './signalingClient';

export interface IceServerConfig {
  urls: string | string[];
  username?: string;
  credential?: string;
}

export const DEFAULT_ICE_SERVERS: IceServerConfig[] = [
  { urls: 'stun:stun.l.google.com:19302' },
  { urls: 'stun:stun1.l.google.com:19302' },
];

const ICE_URL_PREFIXES = ['stun:', 'turn:', 'turns:'];

/**
 * Parses an optional JSON ICE-servers env value (e.g. VITE_ICE_SERVERS with a
 * TURN entry). Falls back to public STUN when absent or malformed, which is
 * not enough for symmetric NAT — deployments behind CGNAT should set TURN.
 */
export function parseIceServers(raw: string | undefined | null): IceServerConfig[] {
  if (!raw || !raw.trim()) return DEFAULT_ICE_SERVERS;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed) || parsed.length === 0 || parsed.length > 10) {
      return DEFAULT_ICE_SERVERS;
    }
    const servers: IceServerConfig[] = [];
    for (const item of parsed) {
      if (typeof item !== 'object' || item === null) return DEFAULT_ICE_SERVERS;
      const record = item as Record<string, unknown>;
      const urlsRaw = record.urls;
      const urls =
        typeof urlsRaw === 'string' ? [urlsRaw] : Array.isArray(urlsRaw) ? urlsRaw : null;
      if (
        !urls ||
        urls.length === 0 ||
        urls.some(
          (u) =>
            typeof u !== 'string' ||
            !ICE_URL_PREFIXES.some((prefix) => u.toLowerCase().startsWith(prefix)),
        )
      ) {
        return DEFAULT_ICE_SERVERS;
      }
      const entry: IceServerConfig = { urls: urls as string[] };
      if (record.username !== undefined) {
        if (typeof record.username !== 'string') return DEFAULT_ICE_SERVERS;
        entry.username = record.username;
      }
      if (record.credential !== undefined) {
        if (typeof record.credential !== 'string') return DEFAULT_ICE_SERVERS;
        entry.credential = record.credential;
      }
      servers.push(entry);
    }
    return servers.length > 0 ? servers : DEFAULT_ICE_SERVERS;
  } catch {
    return DEFAULT_ICE_SERVERS;
  }
}

function readEnvIceServersRaw(): string | undefined {
  try {
    const env = (import.meta as { env?: Record<string, string | undefined> }).env;
    return env?.VITE_ICE_SERVERS;
  } catch {
    return undefined;
  }
}

export function resolveIceServers(raw?: string | null): IceServerConfig[] {
  return parseIceServers(raw ?? readEnvIceServersRaw());
}

function buildRtcConfig(iceServers: IceServerConfig[]): RTCConfiguration {
  return {
    iceServers: iceServers.map((s) => ({
      urls: s.urls,
      ...(s.username ? { username: s.username } : {}),
      ...(s.credential ? { credential: s.credential } : {}),
    })),
  };
}

const RTC_CONFIG: RTCConfiguration = buildRtcConfig(resolveIceServers());

export const MAX_OUTBOUND_RESTART_ATTEMPTS = 3;

export interface OutboundVideoEncoding {
  maxBitrate: number;
  maxFramerate: number;
  scaleResolutionDownBy: number;
  degradationPreference: RTCDegradationPreference;
}

const BASE_VIDEO_ENCODINGS: Record<
  QualityPreset,
  { maxBitrate: number; maxFramerate: number; degradationPreference: RTCDegradationPreference }
> = {
  '720p15': { maxBitrate: 800_000, maxFramerate: 15, degradationPreference: 'balanced' },
  '720p30': { maxBitrate: 1_500_000, maxFramerate: 30, degradationPreference: 'balanced' },
  '1080p30': { maxBitrate: 2_500_000, maxFramerate: 30, degradationPreference: 'balanced' },
  '1080p60': {
    maxBitrate: 4_000_000,
    maxFramerate: 60,
    degradationPreference: 'maintain-framerate',
  },
};

/**
 * Computes outbound WebRTC video encoding parameters scaled by active peer count
 * to avoid CPU/upload saturation in multi-peer mesh rooms.
 */
export function computeOutboundVideoEncoding(
  quality: QualityPreset,
  peerCount: number,
): OutboundVideoEncoding {
  const base = BASE_VIDEO_ENCODINGS[quality];
  const effectivePeers = Math.max(1, peerCount);

  if (effectivePeers === 1) {
    return { ...base, scaleResolutionDownBy: 1 };
  }
  if (effectivePeers === 2) {
    return {
      maxBitrate: Math.round(base.maxBitrate * 0.8),
      maxFramerate: base.maxFramerate,
      scaleResolutionDownBy: 1,
      degradationPreference: base.degradationPreference,
    };
  }
  if (effectivePeers === 3) {
    return {
      maxBitrate: Math.round(base.maxBitrate * 0.65),
      maxFramerate: base.maxFramerate,
      scaleResolutionDownBy: 1,
      degradationPreference: base.degradationPreference,
    };
  }

  return {
    maxBitrate: Math.max(450_000, Math.round(base.maxBitrate / Math.sqrt(effectivePeers))),
    maxFramerate: base.maxFramerate,
    scaleResolutionDownBy: quality === '1080p30' || quality === '1080p60' ? 1.5 : 1,
    degradationPreference: base.degradationPreference,
  };
}

function getCodecPriority(codec: RTCRtpCodec): number {
  const mime = codec.mimeType.toLowerCase();
  if (mime === 'video/h264') {
    const fmtp = codec.sdpFmtpLine?.toLowerCase() ?? '';
    if (/profile-level-id=(?:42e0|4200|4d00)/.test(fmtp)) {
      return 0;
    }
    return 1;
  }
  if (mime === 'video/vp8') return 2;
  if (mime === 'video/vp9') return 4;
  if (mime === 'video/av1') return 5;
  return 3;
}

/**
 * Sorts video codecs to prefer hardware-friendly H.264 (Baseline/Main) and VP8
 * over heavy software codecs (VP9/AV1).
 */
export function sortLightweightVideoCodecs(codecs: RTCRtpCodec[]): RTCRtpCodec[] {
  return [...codecs].sort((a, b) => getCodecPriority(a) - getCodecPriority(b));
}

/**
 * Ensures WebRTC Opus SDP negotiates stereo desktop audio instead of mono voice defaults.
 */
export function preferStereoOpus(sdp: string): string {
  const lineEnding = sdp.includes('\r\n') ? '\r\n' : '\n';
  const lines = sdp.split(/\r?\n/);
  const rtpmapRegex = /^a=rtpmap:(\d+)\s+opus\/48000\/2\b/i;

  let opusPayloadType: string | null = null;
  for (const line of lines) {
    const match = rtpmapRegex.exec(line);
    if (match) {
      opusPayloadType = match[1];
      break;
    }
  }

  if (!opusPayloadType) return sdp;

  const fmtpPrefix = `a=fmtp:${opusPayloadType} `;
  let foundFmtp = false;

  const updated = lines.map((line) => {
    if (!line.startsWith(fmtpPrefix)) return line;
    foundFmtp = true;
    const params = line.slice(fmtpPrefix.length);
    const additions: string[] = [];
    if (!/\bstereo=/.test(params)) additions.push('stereo=1');
    if (!/\bsprop-stereo=/.test(params)) additions.push('sprop-stereo=1');
    if (!/\bmaxaveragebitrate=/.test(params)) additions.push('maxaveragebitrate=128000');
    if (additions.length === 0) return line;
    const separator = params.trim().length > 0 ? ';' : '';
    return `${line}${separator}${additions.join(';')}`;
  });

  if (!foundFmtp) {
    const rtpmapIndex = updated.findIndex((line) => rtpmapRegex.test(line));
    if (rtpmapIndex !== -1) {
      updated.splice(
        rtpmapIndex + 1,
        0,
        `${fmtpPrefix}minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1;maxaveragebitrate=128000`,
      );
    }
  }

  return updated.join(lineEnding);
}

export interface InboundVideoStats {
  kbps: number;
  fps: number;
  width: number;
  height: number;
  lossPct: number;
  jitterMs: number;
}

export interface RoomPeerManagerCallbacks {
  onRemoteStream: (peerId: string, stream: MediaStream) => void;
  onRemoteStreamRemoved: (peerId: string) => void;
  onInboundStateChange?: (peerId: string, state: RTCPeerConnectionState) => void;
  onOutboundStateChange?: (peerId: string, state: RTCPeerConnectionState) => void;
  onReceiverPausedChange?: (peerId: string, receiving: boolean) => void;
  /** Non-fatal WebRTC failures worth surfacing/logging (peerId null = local). */
  onError?: (peerId: string | null, message: string) => void;
  /** A local track ended on its own (e.g. shared window closed). */
  onLocalTrackEnded?: (track: MediaStreamTrack) => void;
}

interface PeerConnectionEntry {
  pc: RTCPeerConnection;
  pendingCandidates: IceCandidatePayload[];
  remoteDescriptionSet: boolean;
  fallbackStream?: MediaStream;
}

/**
 * Manages unidirectional WebRTC connections for a symmetric multi-stream room:
 * - Outbound connections (streamPeerId === localPeerId) send localStream to each remote peer.
 * - Inbound connections (streamPeerId === remotePeerId) receive each remote broadcaster's stream.
 */
export class RoomPeerManager {
  private remotePeerIds = new Set<string>();
  private localStream: MediaStream | null = null;
  private localQuality: QualityPreset = '720p30';
  private outboundPeers = new Map<string, PeerConnectionEntry>();
  private inboundPeers = new Map<string, PeerConnectionEntry>();
  private outboundRestartAttempts = new Map<string, number>();
  private pausedOutboundPeers = new Set<string>();
  private watchedLocalTrackHandlers = new Map<MediaStreamTrack, () => void>();
  private inboundOfferQueues = new Map<string, Promise<void>>();
  private outboundOfferQueues = new Map<string, Promise<void>>();
  private inboundStatsCache = new Map<
    string,
    { bytes: number; frames: number; lost: number; packetTotal: number; at: number }
  >();

  constructor(
    private signaling: Pick<SignalingClient, 'send'>,
    private localPeerId: string,
    private callbacks: RoomPeerManagerCallbacks,
  ) {}

  setInitialPeers(peerIds: string[]): void {
    for (const peerId of peerIds) {
      if (peerId === this.localPeerId) continue;
      this.remotePeerIds.add(peerId);
      if (this.localStream && !this.outboundPeers.has(peerId)) {
        void this.ensureOutboundAndOffer(peerId, this.localStream);
      }
    }
  }

  handlePeerJoined(peerId: string): void {
    if (peerId === this.localPeerId) return;
    this.remotePeerIds.add(peerId);
    if (this.localStream && !this.outboundPeers.has(peerId)) {
      void this.ensureOutboundAndOffer(peerId, this.localStream);
    }
  }

  setLocalStream(stream: MediaStream, quality: QualityPreset = '720p30'): void {
    this.localStream = stream;
    this.localQuality = quality;
    for (const track of stream.getTracks()) {
      this.watchLocalTrack(track);
    }
    for (const targetPeerId of this.remotePeerIds) {
      const existing = this.outboundPeers.get(targetPeerId);
      if (existing) {
        void this.syncTracksAndRenegotiate(targetPeerId, existing, stream);
      } else {
        void this.ensureOutboundAndOffer(targetPeerId, stream);
      }
    }
  }

  private enqueuePeerOp(
    queues: Map<string, Promise<void>>,
    peerId: string,
    op: () => Promise<void>,
  ): Promise<void> {
    const prev = queues.get(peerId);
    // Run synchronously up to the first await when idle so inbound/outbound
    // entries are registered immediately for early ICE candidates.
    const next = (prev ? prev.then(op, op) : op()).finally(() => {
      if (queues.get(peerId) === next) {
        queues.delete(peerId);
      }
    });
    queues.set(peerId, next);
    return next;
  }

  private watchLocalTrack(track: MediaStreamTrack): void {
    if (track.kind !== 'video' || this.watchedLocalTrackHandlers.has(track)) return;
    const handler = () => {
      if (!this.watchedLocalTrackHandlers.has(track)) return;
      if (this.localStream?.getTracks().includes(track)) {
        this.callbacks.onLocalTrackEnded?.(track);
      }
    };
    this.watchedLocalTrackHandlers.set(track, handler);
    if (typeof track.addEventListener === 'function') {
      track.addEventListener('ended', handler);
    } else {
      (track as MediaStreamTrack & { onended?: (() => void) | null }).onended = handler;
    }
  }

  /**
   * Detaches the local stream without closing peer connections. Callers must
   * invoke this *before* stopping tracks themselves so intentional stops are
   * not misreported as spontaneous track-end events.
   */
  detachLocalStream(stream?: MediaStream | null): void {
    if (stream && this.localStream && this.localStream !== stream) return;
    if (this.localStream) {
      for (const track of this.localStream.getTracks()) {
        const handler = this.watchedLocalTrackHandlers.get(track);
        if (handler) {
          if (typeof track.removeEventListener === 'function') {
            track.removeEventListener('ended', handler);
          } else {
            const legacy = track as MediaStreamTrack & { onended?: (() => void) | null };
            if (legacy.onended === handler) legacy.onended = null;
          }
          this.watchedLocalTrackHandlers.delete(track);
        }
      }
    }
    this.localStream = null;
  }

  clearLocalStream(): void {
    this.detachLocalStream();
    this.outboundRestartAttempts.clear();
    for (const entry of this.outboundPeers.values()) {
      entry.pc.close();
    }
    this.outboundPeers.clear();
  }

  private reportError(peerId: string | null, err: unknown, context: string): void {
    const detail = err instanceof Error ? err.message : String(err);
    try {
      this.callbacks.onError?.(peerId, `${context}: ${detail}`);
    } catch {
      // Error reporting must never break WebRTC handling.
    }
  }

  private ensureOutboundAndOffer(targetPeerId: string, stream: MediaStream): Promise<void> {
    return this.enqueuePeerOp(this.outboundOfferQueues, targetPeerId, async () => {
      if (this.localStream !== stream || !this.remotePeerIds.has(targetPeerId)) return;
      try {
        this.closeOutbound(targetPeerId);

        const pc = new RTCPeerConnection(RTC_CONFIG);
        const entry: PeerConnectionEntry = {
          pc,
          pendingCandidates: [],
          remoteDescriptionSet: false,
        };
        this.outboundPeers.set(targetPeerId, entry);

        pc.onicecandidate = (event) => {
          if (event.candidate) {
            try {
              this.signaling.send({
                type: 'ice-candidate',
                targetPeerId,
                streamPeerId: this.localPeerId,
                candidate: event.candidate.toJSON() as IceCandidatePayload,
              });
            } catch {
              // Ignore ICE trickling errors while signaling is reconnecting.
            }
          }
        };

        pc.onconnectionstatechange = () => {
          this.callbacks.onOutboundStateChange?.(targetPeerId, pc.connectionState);
          if (pc.connectionState === 'connected') {
            this.outboundRestartAttempts.delete(targetPeerId);
            return;
          }
          if (this.outboundPeers.get(targetPeerId)?.pc !== pc) return;
          if (pc.connectionState === 'failed') {
            void this.restartOutboundAfterFailure(targetPeerId);
          } else if (pc.connectionState === 'closed') {
            this.closeOutbound(targetPeerId);
          }
        };

        for (const track of stream.getTracks()) {
          pc.addTrack(track, stream);
        }

        this.applyLightweightVideoCodecPreferences(pc, 'sender');
        this.applyPausedOutboundState(targetPeerId);
        await this.createAndSendOffer(targetPeerId, entry);
        await this.reapplyAllOutboundVideoEncodings();
      } catch (err) {
        this.reportError(targetPeerId, err, 'Falha ao iniciar envio para participante');
      }
    });
  }

  private async restartOutboundAfterFailure(targetPeerId: string): Promise<void> {
    const stream = this.localStream;
    const attempts = this.outboundRestartAttempts.get(targetPeerId) ?? 0;
    if (!stream || attempts >= MAX_OUTBOUND_RESTART_ATTEMPTS) {
      this.closeOutbound(targetPeerId);
      if (stream) {
        this.reportError(
          targetPeerId,
          new Error('connection failed'),
          'Conexão P2P falhou após tentativas de recuperação',
        );
      }
      return;
    }
    this.outboundRestartAttempts.set(targetPeerId, attempts + 1);
    await this.ensureOutboundAndOffer(targetPeerId, stream);
  }

  private applyLightweightVideoCodecPreferences(
    pc: RTCPeerConnection,
    direction: 'sender' | 'receiver' = 'sender',
  ): void {
    if (typeof pc.getTransceivers !== 'function') {
      return;
    }

    const capabilities =
      direction === 'receiver' &&
      typeof RTCRtpReceiver !== 'undefined' &&
      typeof RTCRtpReceiver.getCapabilities === 'function'
        ? RTCRtpReceiver.getCapabilities('video')
        : typeof RTCRtpSender !== 'undefined' && typeof RTCRtpSender.getCapabilities === 'function'
          ? RTCRtpSender.getCapabilities('video')
          : null;

    if (!capabilities?.codecs?.length) return;

    try {
      const sortedCodecs = sortLightweightVideoCodecs(capabilities.codecs);

      for (const transceiver of pc.getTransceivers()) {
        const isVideoTransceiver =
          transceiver.sender?.track?.kind === 'video' ||
          transceiver.receiver?.track?.kind === 'video';
        if (isVideoTransceiver && typeof transceiver.setCodecPreferences === 'function') {
          transceiver.setCodecPreferences(sortedCodecs);
        }
      }
    } catch {
      // Ignore if browser/WebRTC implementation rejects codec preferences.
    }
  }

  private async applyOutboundVideoEncoding(pc: RTCPeerConnection): Promise<void> {
    if (typeof pc.getSenders !== 'function') return;
    const videoSender = pc.getSenders().find((sender) => sender.track?.kind === 'video');
    if (
      !videoSender ||
      typeof videoSender.getParameters !== 'function' ||
      typeof videoSender.setParameters !== 'function'
    ) {
      return;
    }

    try {
      const params = videoSender.getParameters();
      const target = computeOutboundVideoEncoding(this.localQuality, this.outboundPeers.size);
      params.degradationPreference = target.degradationPreference;
      if (!params.encodings || params.encodings.length === 0) {
        params.encodings = [{}];
      }
      params.encodings[0] = {
        ...params.encodings[0],
        maxBitrate: target.maxBitrate,
        maxFramerate: target.maxFramerate,
        scaleResolutionDownBy: target.scaleResolutionDownBy,
      };
      await videoSender.setParameters(params).catch(() => {});
    } catch {
      // Ignore if sender parameters cannot be updated in this state.
    }
  }

  private async reapplyAllOutboundVideoEncodings(): Promise<void> {
    await Promise.all(
      Array.from(this.outboundPeers.values(), (entry) => this.applyOutboundVideoEncoding(entry.pc)),
    );
  }

  /**
   * Applies the receiver's pause state to ONE outbound video sender via its
   * encoding `active` flag. The same MediaStreamTrack object is shared by
   * every outbound RTCPeerConnection — toggling `track.enabled` would pause
   * the stream for ALL peers (and the local preview), so it must never be
   * used for per-receiver pausing.
   */
  private applyPausedOutboundState(targetPeerId: string): void {
    const entry = this.outboundPeers.get(targetPeerId);
    if (!entry || typeof entry.pc.getSenders !== 'function') return;
    const active = !this.pausedOutboundPeers.has(targetPeerId);
    for (const sender of entry.pc.getSenders()) {
      if (sender.track?.kind !== 'video' && sender.track?.kind !== 'audio') continue;
      if (
        typeof sender.getParameters !== 'function' ||
        typeof sender.setParameters !== 'function'
      ) {
        continue;
      }
      try {
        const params = sender.getParameters();
        if (!params.encodings || params.encodings.length === 0) {
          params.encodings = [{}];
        }
        params.encodings[0] = { ...params.encodings[0], active };
        void Promise.resolve(sender.setParameters(params)).catch(() => {});
      } catch {
        // Sender parameters can be inaccessible while the connection closes.
      }
    }
  }

  handleReceiverState(fromPeerId: string, streamPeerId: string, receiving: boolean): void {
    if (streamPeerId !== this.localPeerId || fromPeerId === this.localPeerId) return;
    if (receiving) {
      this.pausedOutboundPeers.delete(fromPeerId);
    } else {
      this.pausedOutboundPeers.add(fromPeerId);
    }
    this.applyPausedOutboundState(fromPeerId);
    this.callbacks.onReceiverPausedChange?.(fromPeerId, receiving);
  }

  /** Encoding currently applied to outbound video (scaled by peer count). */
  getEffectiveOutboundEncoding(): OutboundVideoEncoding {
    return computeOutboundVideoEncoding(this.localQuality, this.outboundPeers.size);
  }

  /** Snapshot of inbound video stats per streaming peer; {} when unavailable. */
  async collectInboundVideoStats(): Promise<Record<string, InboundVideoStats>> {
    const out: Record<string, InboundVideoStats> = {};
    const now = Date.now();
    await Promise.all(
      Array.from(this.inboundPeers.entries()).map(async ([peerId, entry]) => {
        try {
          if (typeof entry.pc.getStats !== 'function') return;
          const report = await entry.pc.getStats();
          let inbound: Record<string, unknown> | undefined;
          for (const stat of report.values()) {
            const record = stat as unknown as Record<string, unknown>;
            if (
              record.type === 'inbound-rtp' &&
              (record.kind === 'video' || record.mediaType === 'video')
            ) {
              inbound = record;
              break;
            }
          }
          if (!inbound) return;
          const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
          const bytes = num(inbound.bytesReceived);
          const frames = num(inbound.framesDecoded) || num(inbound.framesReceived);
          const lost = num(inbound.packetsLost);
          const packetTotal = num(inbound.packetsReceived) + lost;
          const prev = this.inboundStatsCache.get(peerId);
          let kbps = 0;
          let fps = Math.round(num(inbound.framesPerSecond));
          let lossPct = 0;
          if (prev && now > prev.at) {
            const dtSec = (now - prev.at) / 1000;
            kbps = Math.max(0, Math.round(((bytes - prev.bytes) * 8) / dtSec / 1000));
            fps = Math.max(0, Math.round((frames - prev.frames) / dtSec));
            const lostDelta = lost - prev.lost;
            const totalDelta = packetTotal - prev.packetTotal;
            lossPct =
              totalDelta > 0 ? Math.round((Math.max(0, lostDelta) / totalDelta) * 1000) / 10 : 0;
          }
          this.inboundStatsCache.set(peerId, { bytes, frames, lost, packetTotal, at: now });
          out[peerId] = {
            kbps,
            fps,
            width: num(inbound.frameWidth),
            height: num(inbound.frameHeight),
            lossPct,
            jitterMs: Math.round(num(inbound.jitter) * 1000),
          };
        } catch {
          // Stats are best-effort telemetry; one bad PC must not break the poll.
        }
      }),
    );
    return out;
  }

  private async syncTracksAndRenegotiate(
    targetPeerId: string,
    entry: PeerConnectionEntry,
    stream: MediaStream,
  ): Promise<void> {
    try {
      const { pc } = entry;
      const senders = pc.getSenders();
      const newTracks = stream.getTracks();

      const canReplaceInPlace =
        senders.length === newTracks.length &&
        senders.every((sender) => typeof sender.replaceTrack === 'function') &&
        senders.every((sender) => {
          const kind = sender.track?.kind;
          return kind === 'video' || kind === 'audio';
        });

      if (canReplaceInPlace) {
        const remainingTracks = [...newTracks];
        const paired: Array<{ sender: RTCRtpSender; track: MediaStreamTrack }> = [];

        for (const sender of senders) {
          const kind = sender.track?.kind;
          const matchIdx = remainingTracks.findIndex((t) => t.kind === kind);
          if (matchIdx === -1) {
            paired.length = 0;
            break;
          }
          const [matched] = remainingTracks.splice(matchIdx, 1);
          paired.push({ sender, track: matched! });
        }

        if (paired.length === senders.length) {
          for (const { sender, track } of paired) {
            await sender.replaceTrack(track);
          }
          this.applyPausedOutboundState(targetPeerId);
          await this.applyOutboundVideoEncoding(pc);
          return;
        }
      }

      for (const sender of senders) {
        pc.removeTrack(sender);
      }
      for (const track of newTracks) {
        pc.addTrack(track, stream);
      }
      this.applyLightweightVideoCodecPreferences(pc);
      this.applyPausedOutboundState(targetPeerId);
      await this.applyOutboundVideoEncoding(pc);
      entry.remoteDescriptionSet = false;
      entry.pendingCandidates = [];
      await this.createAndSendOffer(targetPeerId, entry);
    } catch (err) {
      this.reportError(targetPeerId, err, 'Falha ao trocar a transmissão');
    }
  }

  private async createAndSendOffer(
    targetPeerId: string,
    entry: PeerConnectionEntry,
  ): Promise<void> {
    try {
      const { pc } = entry;
      // A previous offer may still be outstanding (fast screen switching);
      // roll back to stable before renegotiating instead of throwing.
      if (pc.signalingState && pc.signalingState !== 'stable' && pc.signalingState !== 'closed') {
        try {
          await pc.setLocalDescription({ type: 'rollback' } as RTCSessionDescriptionInit);
        } catch {
          // Rollback is best-effort; createOffer below will surface real errors.
        }
      }
      const offer = await pc.createOffer();
      const tunedOffer: RTCSessionDescriptionInit = offer.sdp
        ? { type: offer.type, sdp: preferStereoOpus(offer.sdp) }
        : offer;
      await pc.setLocalDescription(tunedOffer);
      if (pc.localDescription) {
        this.signaling.send({
          type: 'offer',
          targetPeerId,
          streamPeerId: this.localPeerId,
          sdp: {
            type: 'offer',
            sdp: pc.localDescription.sdp,
          },
        });
      }
    } catch (err) {
      this.reportError(targetPeerId, err, 'Falha ao negociar transmissão');
    }
  }

  private watchRemoteTrack(streamPeerId: string, track: MediaStreamTrack): void {
    if (track.kind !== 'video') return;
    const handler = () => {
      this.callbacks.onRemoteStreamRemoved(streamPeerId);
    };
    if (typeof track.addEventListener === 'function') {
      track.addEventListener('ended', handler);
    } else {
      (track as MediaStreamTrack & { onended?: (() => void) | null }).onended = handler;
    }
  }

  private closeInboundEntry(streamPeerId: string): void {
    const entry = this.inboundPeers.get(streamPeerId);
    if (!entry) return;
    try {
      entry.pc.close();
    } catch {
      // Already closed.
    }
    if (entry.fallbackStream) {
      for (const track of entry.fallbackStream.getTracks()) {
        entry.fallbackStream.removeTrack(track);
      }
    }
    this.inboundPeers.delete(streamPeerId);
  }

  private getOrCreateInboundEntry(fromPeerId: string, streamPeerId: string): PeerConnectionEntry {
    const existing = this.inboundPeers.get(streamPeerId);
    if (existing && existing.pc.connectionState !== 'closed') return existing;
    if (existing) this.closeInboundEntry(streamPeerId);

    const pc = new RTCPeerConnection(RTC_CONFIG);
    const fallbackStream = new MediaStream();
    const entry: PeerConnectionEntry = {
      pc,
      pendingCandidates: [],
      remoteDescriptionSet: false,
      fallbackStream,
    };
    this.inboundPeers.set(streamPeerId, entry);

    pc.ontrack = (event) => {
      this.watchRemoteTrack(streamPeerId, event.track);
      if (event.streams[0]) {
        this.callbacks.onRemoteStream(streamPeerId, event.streams[0]);
        return;
      }
      fallbackStream.addTrack(event.track);
      this.callbacks.onRemoteStream(streamPeerId, fallbackStream);
    };

    pc.onicecandidate = (event) => {
      if (event.candidate) {
        try {
          this.signaling.send({
            type: 'ice-candidate',
            targetPeerId: fromPeerId,
            streamPeerId,
            candidate: event.candidate.toJSON() as IceCandidatePayload,
          });
        } catch {
          // Ignore ICE trickling errors while signaling is reconnecting.
        }
      }
    };

    pc.onconnectionstatechange = () => {
      this.callbacks.onInboundStateChange?.(streamPeerId, pc.connectionState);
    };

    return entry;
  }

  private async answerOffer(
    entry: PeerConnectionEntry,
    fromPeerId: string,
    streamPeerId: string,
    sdp: SessionDescriptionPayload,
  ): Promise<void> {
    const { pc } = entry;
    await pc.setRemoteDescription(new RTCSessionDescription(sdp));
    entry.remoteDescriptionSet = true;
    await this.drainPendingCandidates(entry);

    this.applyLightweightVideoCodecPreferences(pc, 'receiver');

    const answer = await pc.createAnswer();
    const tunedAnswer: RTCSessionDescriptionInit = answer.sdp
      ? { type: answer.type, sdp: preferStereoOpus(answer.sdp) }
      : answer;
    await pc.setLocalDescription(tunedAnswer);

    if (pc.localDescription) {
      this.signaling.send({
        type: 'answer',
        targetPeerId: fromPeerId,
        streamPeerId,
        sdp: {
          type: 'answer',
          sdp: pc.localDescription.sdp,
        },
      });
    }
  }

  handleOffer(
    fromPeerId: string,
    streamPeerId: string,
    sdp: SessionDescriptionPayload,
  ): Promise<void> {
    if (streamPeerId !== fromPeerId || fromPeerId === this.localPeerId) {
      return Promise.resolve();
    }

    return this.enqueuePeerOp(this.inboundOfferQueues, streamPeerId, async () => {
      // Register entry synchronously before any await so early ICE candidates are queued, not dropped.
      const entry = this.getOrCreateInboundEntry(fromPeerId, streamPeerId);
      try {
        await this.answerOffer(entry, fromPeerId, streamPeerId, sdp);
      } catch (err) {
        // Stale/closed connection (e.g. sender restarted after ICE failure):
        // drop it and retry once on a fresh RTCPeerConnection.
        this.closeInboundEntry(streamPeerId);
        try {
          const fresh = this.getOrCreateInboundEntry(fromPeerId, streamPeerId);
          await this.answerOffer(fresh, fromPeerId, streamPeerId, sdp);
        } catch (retryErr) {
          this.closeInboundEntry(streamPeerId);
          this.reportError(fromPeerId, retryErr, 'Falha ao receber transmissão');
          void err;
        }
      }
    });
  }

  async handleAnswer(
    fromPeerId: string,
    streamPeerId: string,
    sdp: SessionDescriptionPayload,
  ): Promise<void> {
    if (streamPeerId !== this.localPeerId) return;
    const entry = this.outboundPeers.get(fromPeerId);
    if (!entry) return;

    try {
      await entry.pc.setRemoteDescription(new RTCSessionDescription(sdp));
      entry.remoteDescriptionSet = true;
      await this.drainPendingCandidates(entry);
      await this.applyOutboundVideoEncoding(entry.pc);
    } catch (err) {
      this.reportError(fromPeerId, err, 'Falha ao confirmar transmissão');
    }
  }

  async handleIceCandidate(
    fromPeerId: string,
    streamPeerId: string,
    candidate: IceCandidatePayload,
  ): Promise<void> {
    try {
      let entry: PeerConnectionEntry | undefined;
      if (streamPeerId === this.localPeerId) {
        entry = this.outboundPeers.get(fromPeerId);
      } else if (streamPeerId === fromPeerId) {
        entry = this.inboundPeers.get(streamPeerId);
      }

      if (!entry) return;

      if (!entry.remoteDescriptionSet) {
        entry.pendingCandidates.push(candidate);
        return;
      }

      await entry.pc.addIceCandidate(new RTCIceCandidate(candidate)).catch(() => {});
    } catch (err) {
      this.reportError(fromPeerId, err, 'Falha ao processar candidato ICE');
    }
  }

  private async drainPendingCandidates(entry: PeerConnectionEntry): Promise<void> {
    if (entry.pendingCandidates.length === 0) return;
    const queued = entry.pendingCandidates.splice(0);
    for (const candidate of queued) {
      await entry.pc.addIceCandidate(new RTCIceCandidate(candidate)).catch(() => {});
    }
  }

  handlePeerStreamStopped(peerId: string): void {
    this.inboundStatsCache.delete(peerId);
    this.closeInboundEntry(peerId);
    this.callbacks.onRemoteStreamRemoved(peerId);
  }

  handlePeerLeft(peerId: string): void {
    this.remotePeerIds.delete(peerId);
    this.inboundStatsCache.delete(peerId);
    this.pausedOutboundPeers.delete(peerId);
    this.outboundRestartAttempts.delete(peerId);
    this.closeOutbound(peerId);
    this.handlePeerStreamStopped(peerId);
  }

  private closeOutbound(targetPeerId: string): void {
    const entry = this.outboundPeers.get(targetPeerId);
    if (!entry) return;
    entry.pc.close();
    this.outboundPeers.delete(targetPeerId);
    if (this.outboundPeers.size > 0) {
      void this.reapplyAllOutboundVideoEncodings();
    }
  }

  closeAll(): void {
    this.detachLocalStream();
    this.remotePeerIds.clear();
    this.outboundRestartAttempts.clear();
    this.inboundStatsCache.clear();
    this.pausedOutboundPeers.clear();
    for (const entry of this.outboundPeers.values()) {
      entry.pc.close();
    }
    this.outboundPeers.clear();
    for (const streamPeerId of [...this.inboundPeers.keys()]) {
      this.closeInboundEntry(streamPeerId);
    }
  }
}
