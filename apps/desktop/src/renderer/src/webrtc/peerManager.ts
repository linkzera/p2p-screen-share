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

export class BroadcasterPeerManager {
  private peers = new Map<string, RTCPeerConnection>();
  private stream: MediaStream | null = null;
  private onViewerCountChange?: (count: number) => void;

  constructor(
    private signaling: SignalingClient,
    onViewerCountChange?: (count: number) => void,
  ) {
    this.onViewerCountChange = onViewerCountChange;
  }

  setStream(stream: MediaStream): void {
    this.stream = stream;
    for (const [peerId, pc] of this.peers.entries()) {
      void this.syncTracksAndRenegotiate(peerId, pc, stream);
    }
  }

  private async syncTracksAndRenegotiate(
    peerId: string,
    pc: RTCPeerConnection,
    stream: MediaStream,
  ): Promise<void> {
    const senders = pc.getSenders();
    for (const sender of senders) {
      pc.removeTrack(sender);
    }
    for (const track of stream.getTracks()) {
      pc.addTrack(track, stream);
    }
    await this.createAndSendOffer(peerId, pc);
  }

  async handlePeerJoined(peerId: string): Promise<void> {
    if (this.peers.has(peerId)) {
      this.peers.get(peerId)?.close();
      this.peers.delete(peerId);
    }

    const pc = new RTCPeerConnection(RTC_CONFIG);
    this.peers.set(peerId, pc);
    this.onViewerCountChange?.(this.peers.size);

    pc.onicecandidate = (event) => {
      if (event.candidate) {
        this.signaling.send({
          type: 'ice-candidate',
          targetPeerId: peerId,
          candidate: event.candidate.toJSON() as IceCandidatePayload,
        });
      }
    };

    pc.onconnectionstatechange = () => {
      if (pc.connectionState === 'failed' || pc.connectionState === 'closed') {
        this.handlePeerLeft(peerId);
      }
    };

    if (this.stream) {
      for (const track of this.stream.getTracks()) {
        pc.addTrack(track, this.stream);
      }
    }

    await this.createAndSendOffer(peerId, pc);
  }

  private async createAndSendOffer(peerId: string, pc: RTCPeerConnection): Promise<void> {
    const offer = await pc.createOffer();
    const tunedOffer: RTCSessionDescriptionInit = offer.sdp
      ? { type: offer.type, sdp: preferStereoOpus(offer.sdp) }
      : offer;
    await pc.setLocalDescription(tunedOffer);
    if (pc.localDescription) {
      this.signaling.send({
        type: 'offer',
        targetPeerId: peerId,
        sdp: {
          type: 'offer',
          sdp: pc.localDescription.sdp,
        },
      });
    }
  }

  async handleAnswer(peerId: string, sdp: SessionDescriptionPayload): Promise<void> {
    const pc = this.peers.get(peerId);
    if (!pc) return;
    await pc.setRemoteDescription(new RTCSessionDescription(sdp));
  }

  async handleIceCandidate(peerId: string, candidate: IceCandidatePayload): Promise<void> {
    const pc = this.peers.get(peerId);
    if (!pc) return;
    await pc.addIceCandidate(new RTCIceCandidate(candidate));
  }

  handlePeerLeft(peerId: string): void {
    const pc = this.peers.get(peerId);
    if (!pc) return;
    pc.close();
    this.peers.delete(peerId);
    this.onViewerCountChange?.(this.peers.size);
  }

  closeAll(): void {
    for (const pc of this.peers.values()) {
      pc.close();
    }
    this.peers.clear();
    this.onViewerCountChange?.(0);
  }
}

export class ViewerPeerManager {
  private pc: RTCPeerConnection | null = null;
  private remoteStream = new MediaStream();

  constructor(
    private signaling: SignalingClient,
    private broadcasterId: string,
    private onRemoteStream: (stream: MediaStream) => void,
    private onStateChange: (state: RTCPeerConnectionState) => void,
  ) {
    this.initConnection();
  }

  private initConnection(): void {
    const pc = new RTCPeerConnection(RTC_CONFIG);
    this.pc = pc;

    pc.ontrack = (event) => {
      if (event.streams[0]) {
        this.onRemoteStream(event.streams[0]);
        return;
      }
      this.remoteStream.addTrack(event.track);
      this.onRemoteStream(this.remoteStream);
    };

    pc.onicecandidate = (event) => {
      if (event.candidate) {
        this.signaling.send({
          type: 'ice-candidate',
          targetPeerId: this.broadcasterId,
          candidate: event.candidate.toJSON() as IceCandidatePayload,
        });
      }
    };

    pc.onconnectionstatechange = () => {
      this.onStateChange(pc.connectionState);
    };
  }

  async handleOffer(sdp: SessionDescriptionPayload): Promise<void> {
    if (!this.pc) return;
    await this.pc.setRemoteDescription(new RTCSessionDescription(sdp));
    const answer = await this.pc.createAnswer();
    const tunedAnswer: RTCSessionDescriptionInit = answer.sdp
      ? { type: answer.type, sdp: preferStereoOpus(answer.sdp) }
      : answer;
    await this.pc.setLocalDescription(tunedAnswer);
    if (this.pc.localDescription) {
      this.signaling.send({
        type: 'answer',
        targetPeerId: this.broadcasterId,
        sdp: {
          type: 'answer',
          sdp: this.pc.localDescription.sdp,
        },
      });
    }
  }

  async handleIceCandidate(candidate: IceCandidatePayload): Promise<void> {
    if (!this.pc) return;
    await this.pc.addIceCandidate(new RTCIceCandidate(candidate));
  }

  close(): void {
    if (this.pc) {
      this.pc.close();
      this.pc = null;
    }
    for (const track of this.remoteStream.getTracks()) {
      this.remoteStream.removeTrack(track);
    }
    this.remoteStream = new MediaStream();
  }
}
