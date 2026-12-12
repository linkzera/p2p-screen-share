import type { IceCandidatePayload, SessionDescriptionPayload } from '@p2p/shared';
import type { QualityPreset } from '../audio/mediaCapture';
import type { SignalingClient } from './signalingClient';

const RTC_CONFIG: RTCConfiguration = {
  iceServers: [
    { urls: 'stun:stun.l.google.com:19302' },
    { urls: 'stun:stun1.l.google.com:19302' },
  ],
};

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
  '1080p60': { maxBitrate: 4_000_000, maxFramerate: 60, degradationPreference: 'maintain-framerate' },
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

export interface RoomPeerManagerCallbacks {
  onRemoteStream: (peerId: string, stream: MediaStream) => void;
  onRemoteStreamRemoved: (peerId: string) => void;
  onInboundStateChange?: (peerId: string, state: RTCPeerConnectionState) => void;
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
    for (const targetPeerId of this.remotePeerIds) {
      const existing = this.outboundPeers.get(targetPeerId);
      if (existing) {
        void this.syncTracksAndRenegotiate(targetPeerId, existing, stream);
      } else {
        void this.ensureOutboundAndOffer(targetPeerId, stream);
      }
    }
  }

  clearLocalStream(): void {
    this.localStream = null;
    for (const entry of this.outboundPeers.values()) {
      entry.pc.close();
    }
    this.outboundPeers.clear();
  }

  private async ensureOutboundAndOffer(targetPeerId: string, stream: MediaStream): Promise<void> {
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
      if (pc.connectionState === 'failed' || pc.connectionState === 'closed') {
        if (this.outboundPeers.get(targetPeerId)?.pc === pc) {
          this.closeOutbound(targetPeerId);
        }
      }
    };

    for (const track of stream.getTracks()) {
      pc.addTrack(track, stream);
    }

    this.applyLightweightVideoCodecPreferences(pc, 'sender');
    await this.createAndSendOffer(targetPeerId, entry);
    await this.reapplyAllOutboundVideoEncodings();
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

  private async syncTracksAndRenegotiate(
    targetPeerId: string,
    entry: PeerConnectionEntry,
    stream: MediaStream,
  ): Promise<void> {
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
    await this.applyOutboundVideoEncoding(pc);
    entry.remoteDescriptionSet = false;
    entry.pendingCandidates = [];
    await this.createAndSendOffer(targetPeerId, entry);
  }

  private async createAndSendOffer(
    targetPeerId: string,
    entry: PeerConnectionEntry,
  ): Promise<void> {
    const { pc } = entry;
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
  }

  private getOrCreateInboundEntry(fromPeerId: string, streamPeerId: string): PeerConnectionEntry {
    const existing = this.inboundPeers.get(streamPeerId);
    if (existing) return existing;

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

  async handleOffer(
    fromPeerId: string,
    streamPeerId: string,
    sdp: SessionDescriptionPayload,
  ): Promise<void> {
    if (streamPeerId !== fromPeerId || fromPeerId === this.localPeerId) return;

    // Register entry synchronously before any await so early ICE candidates are queued, not dropped.
    const entry = this.getOrCreateInboundEntry(fromPeerId, streamPeerId);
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

  async handleAnswer(
    fromPeerId: string,
    streamPeerId: string,
    sdp: SessionDescriptionPayload,
  ): Promise<void> {
    if (streamPeerId !== this.localPeerId) return;
    const entry = this.outboundPeers.get(fromPeerId);
    if (!entry) return;

    await entry.pc.setRemoteDescription(new RTCSessionDescription(sdp));
    entry.remoteDescriptionSet = true;
    await this.drainPendingCandidates(entry);
    await this.applyOutboundVideoEncoding(entry.pc);
  }

  async handleIceCandidate(
    fromPeerId: string,
    streamPeerId: string,
    candidate: IceCandidatePayload,
  ): Promise<void> {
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
  }

  private async drainPendingCandidates(entry: PeerConnectionEntry): Promise<void> {
    if (entry.pendingCandidates.length === 0) return;
    const queued = entry.pendingCandidates.splice(0);
    for (const candidate of queued) {
      await entry.pc.addIceCandidate(new RTCIceCandidate(candidate)).catch(() => {});
    }
  }

  handlePeerStreamStopped(peerId: string): void {
    const entry = this.inboundPeers.get(peerId);
    if (entry) {
      entry.pc.close();
      if (entry.fallbackStream) {
        for (const track of entry.fallbackStream.getTracks()) {
          entry.fallbackStream.removeTrack(track);
        }
      }
      this.inboundPeers.delete(peerId);
    }
    this.callbacks.onRemoteStreamRemoved(peerId);
  }

  handlePeerLeft(peerId: string): void {
    this.remotePeerIds.delete(peerId);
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
    this.localStream = null;
    this.remotePeerIds.clear();
    for (const entry of this.outboundPeers.values()) {
      entry.pc.close();
    }
    this.outboundPeers.clear();
    for (const entry of this.inboundPeers.values()) {
      entry.pc.close();
      if (entry.fallbackStream) {
        for (const track of entry.fallbackStream.getTracks()) {
          entry.fallbackStream.removeTrack(track);
        }
      }
    }
    this.inboundPeers.clear();
  }
}
