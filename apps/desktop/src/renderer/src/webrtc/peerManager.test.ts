import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ClientMessage } from '@p2p/shared';
import { RoomPeerManager, preferStereoOpus } from './peerManager';

interface MockTrack {
  id: string;
  stop: () => void;
}

class MockMediaStream {
  private tracks: MockTrack[];
  constructor(tracks: MockTrack[] = []) {
    this.tracks = [...tracks];
  }
  getTracks(): MockTrack[] {
    return this.tracks;
  }
  addTrack(track: MockTrack): void {
    this.tracks.push(track);
  }
  removeTrack(track: MockTrack): void {
    this.tracks = this.tracks.filter((t) => t !== track);
  }
}

class MockRTCPeerConnection {
  static instances: MockRTCPeerConnection[] = [];

  localDescription: { type: 'offer' | 'answer'; sdp: string } | null = null;
  remoteDescription: { type: 'offer' | 'answer'; sdp: string } | null = null;
  connectionState: RTCPeerConnectionState = 'new';
  onicecandidate: ((event: { candidate: { toJSON: () => unknown } | null }) => void) | null = null;
  onconnectionstatechange: (() => void) | null = null;
  ontrack: ((event: { streams: MockMediaStream[]; track: MockTrack }) => void) | null = null;

  addedTracks: MockTrack[] = [];
  addedCandidates: unknown[] = [];
  closed = false;

  constructor() {
    MockRTCPeerConnection.instances.push(this);
  }

  addTrack(track: MockTrack): { track: MockTrack } {
    this.addedTracks.push(track);
    return { track };
  }

  getSenders(): Array<{ track: MockTrack }> {
    return this.addedTracks.map((track) => ({ track }));
  }

  removeTrack(sender: { track: MockTrack }): void {
    this.addedTracks = this.addedTracks.filter((t) => t !== sender.track);
  }

  async createOffer(): Promise<RTCSessionDescriptionInit> {
    return {
      type: 'offer',
      sdp: 'v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\n',
    };
  }

  async createAnswer(): Promise<RTCSessionDescriptionInit> {
    return {
      type: 'answer',
      sdp: 'v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\n',
    };
  }

  async setLocalDescription(desc: RTCSessionDescriptionInit): Promise<void> {
    this.localDescription = { type: desc.type as 'offer' | 'answer', sdp: desc.sdp ?? '' };
  }

  async setRemoteDescription(desc: { type: 'offer' | 'answer'; sdp: string }): Promise<void> {
    this.remoteDescription = desc;
  }

  async addIceCandidate(candidate: unknown): Promise<void> {
    this.addedCandidates.push(candidate);
  }

  close(): void {
    this.closed = true;
    this.connectionState = 'closed';
  }
}

describe('preferStereoOpus', () => {
  it('adds stereo=1, sprop-stereo=1, and maxaveragebitrate=128000 to Opus fmtp line', () => {
    const sdp = [
      'v=0',
      'm=audio 9 UDP/TLS/RTP/SAVPF 111 103',
      'a=rtpmap:111 opus/48000/2',
      'a=fmtp:111 minptime=10;useinbandfec=1',
      'a=rtpmap:103 ISAC/16000',
    ].join('\r\n');

    const tuned = preferStereoOpus(sdp);
    expect(tuned).toContain(
      'a=fmtp:111 minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1;maxaveragebitrate=128000',
    );
    expect(tuned).toContain('\r\n');
  });

  it('creates an fmtp line if Opus rtpmap exists without fmtp', () => {
    const sdp = [
      'm=audio 9 UDP/TLS/RTP/SAVPF 111',
      'a=rtpmap:111 opus/48000/2',
    ].join('\n');

    const tuned = preferStereoOpus(sdp);
    expect(tuned).toContain(
      'a=fmtp:111 minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1;maxaveragebitrate=128000',
    );
  });
});

async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

describe('RoomPeerManager', () => {
  beforeEach(() => {
    MockRTCPeerConnection.instances = [];
    vi.stubGlobal('RTCPeerConnection', MockRTCPeerConnection);
    vi.stubGlobal(
      'RTCSessionDescription',
      class {
        constructor(init: Record<string, unknown>) {
          Object.assign(this, init);
        }
      },
    );
    vi.stubGlobal(
      'RTCIceCandidate',
      class {
        constructor(init: Record<string, unknown>) {
          Object.assign(this, init);
        }
      },
    );
    vi.stubGlobal('MediaStream', MockMediaStream);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('sends offers to existing and newly joined peers when streaming locally', async () => {
    const sent: ClientMessage[] = [];
    const manager = new RoomPeerManager({ send: (m) => sent.push(m) }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    manager.setInitialPeers(['peer-a']);
    const stream = new MockMediaStream([{ id: 't1', stop: vi.fn() }]) as unknown as MediaStream;
    manager.setLocalStream(stream);
    await flushMicrotasks();

    expect(sent).toContainEqual({
      type: 'offer',
      targetPeerId: 'peer-a',
      streamPeerId: 'local-1',
      sdp: expect.objectContaining({ type: 'offer' }),
    });

    manager.handlePeerJoined('peer-b');
    await flushMicrotasks();

    expect(sent).toContainEqual({
      type: 'offer',
      targetPeerId: 'peer-b',
      streamPeerId: 'local-1',
      sdp: expect.objectContaining({ type: 'offer' }),
    });
  });

  it('handles simultaneous inbound and outbound streams and queues early ICE candidates', async () => {
    const sent: ClientMessage[] = [];
    const onRemoteStream = vi.fn();
    const onRemoteStreamRemoved = vi.fn();
    const manager = new RoomPeerManager({ send: (m) => sent.push(m) }, 'local-1', {
      onRemoteStream,
      onRemoteStreamRemoved,
    });

    manager.setInitialPeers(['peer-a']);

    // Receive offer from peer-a and an ICE candidate before setRemoteDescription resolves
    const offerPromise = manager.handleOffer('peer-a', 'peer-a', {
      type: 'offer',
      sdp: 'v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\n',
    });

    await manager.handleIceCandidate('peer-a', 'peer-a', {
      candidate: 'candidate:early',
      sdpMid: '0',
      sdpMLineIndex: 0,
    });

    await offerPromise;

    const inboundPc = MockRTCPeerConnection.instances[0]!;
    expect(inboundPc.addedCandidates).toEqual([
      { candidate: 'candidate:early', sdpMid: '0', sdpMLineIndex: 0 },
    ]);
    expect(sent).toContainEqual({
      type: 'answer',
      targetPeerId: 'peer-a',
      streamPeerId: 'peer-a',
      sdp: expect.objectContaining({ type: 'answer' }),
    });

    // Simulate inbound track arriving
    const remoteStream = new MockMediaStream([{ id: 'r1', stop: vi.fn() }]);
    inboundPc.ontrack?.({ streams: [remoteStream], track: { id: 'r1', stop: vi.fn() } });
    expect(onRemoteStream).toHaveBeenCalledWith('peer-a', remoteStream);

    // Local peer also starts streaming while watching peer-a
    const localStream = new MockMediaStream([{ id: 'l1', stop: vi.fn() }]) as unknown as MediaStream;
    manager.setLocalStream(localStream);
    await flushMicrotasks();

    const outboundPc = MockRTCPeerConnection.instances[1]!;
    expect(sent).toContainEqual({
      type: 'offer',
      targetPeerId: 'peer-a',
      streamPeerId: 'local-1',
      sdp: expect.objectContaining({ type: 'offer' }),
    });

    await manager.handleAnswer('peer-a', 'local-1', {
      type: 'answer',
      sdp: 'v=0\r\n',
    });
    expect(outboundPc.remoteDescription).toEqual({ type: 'answer', sdp: 'v=0\r\n' });

    // Stopping local stream closes outbound only, keeping inbound alive
    manager.clearLocalStream();
    expect(outboundPc.closed).toBe(true);
    expect(inboundPc.closed).toBe(false);

    // Peer stops streaming -> closes inbound and notifies callback
    manager.handlePeerStreamStopped('peer-a');
    expect(inboundPc.closed).toBe(true);
    expect(onRemoteStreamRemoved).toHaveBeenCalledWith('peer-a');
  });
});
