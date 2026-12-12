import type { IceCandidatePayload, SessionDescriptionPayload } from '@p2p/shared';
import type { SignalingClient } from './signalingClient';

const RTC_CONFIG: RTCConfiguration = {
  iceServers: [
    { urls: 'stun:stun.l.google.com:19302' },
    { urls: 'stun:stun1.l.google.com:19302' },
  ],
};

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

  setLocalStream(stream: MediaStream): void {
    this.localStream = stream;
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
        this.signaling.send({
          type: 'ice-candidate',
          targetPeerId,
          streamPeerId: this.localPeerId,
          candidate: event.candidate.toJSON() as IceCandidatePayload,
        });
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

    await this.createAndSendOffer(targetPeerId, entry);
  }

  private async syncTracksAndRenegotiate(
    targetPeerId: string,
    entry: PeerConnectionEntry,
    stream: MediaStream,
  ): Promise<void> {
    const { pc } = entry;
    for (const sender of pc.getSenders()) {
      pc.removeTrack(sender);
    }
    for (const track of stream.getTracks()) {
      pc.addTrack(track, stream);
    }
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
        this.signaling.send({
          type: 'ice-candidate',
          targetPeerId: fromPeerId,
          streamPeerId,
          candidate: event.candidate.toJSON() as IceCandidatePayload,
        });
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
