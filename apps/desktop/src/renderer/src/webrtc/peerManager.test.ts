import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ClientMessage } from '@p2p/shared';
import {
  RoomPeerManager,
  computeOutboundVideoEncoding,
  parseIceServers,
  preferStereoOpus,
  sortLightweightVideoCodecs,
} from './peerManager';

interface MockTrack {
  id: string;
  kind?: 'video' | 'audio';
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
    const sdp = ['m=audio 9 UDP/TLS/RTP/SAVPF 111', 'a=rtpmap:111 opus/48000/2'].join('\n');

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
    const localStream = new MockMediaStream([
      { id: 'l1', stop: vi.fn() },
    ]) as unknown as MediaStream;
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

  it('replaces tracks in place without renegotiating SDP when kinds match, and falls back when track set changes', async () => {
    const sent: ClientMessage[] = [];
    const replacedTracks: MockTrack[] = [];
    const manager = new RoomPeerManager({ send: (m) => sent.push(m) }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    manager.setInitialPeers(['peer-a']);
    const v1: MockTrack = { id: 'v1', kind: 'video', stop: vi.fn() };
    const a1: MockTrack = { id: 'a1', kind: 'audio', stop: vi.fn() };
    manager.setLocalStream(new MockMediaStream([v1, a1]) as unknown as MediaStream, '720p30');
    await flushMicrotasks();

    const outboundPc = MockRTCPeerConnection.instances[0]!;
    const senders = outboundPc.addedTracks.map((track) => ({
      track,
      replaceTrack: vi.fn(async (next: MockTrack) => {
        replacedTracks.push(next);
      }),
    }));
    outboundPc.getSenders = () => senders;

    expect(sent.filter((m) => m.type === 'offer')).toHaveLength(1);

    const v2: MockTrack = { id: 'v2', kind: 'video', stop: vi.fn() };
    const a2: MockTrack = { id: 'a2', kind: 'audio', stop: vi.fn() };
    manager.setLocalStream(new MockMediaStream([v2, a2]) as unknown as MediaStream, '720p15');
    await flushMicrotasks();

    expect(replacedTracks).toEqual([v2, a2]);
    expect(sent.filter((m) => m.type === 'offer')).toHaveLength(1);

    // Changing track count (video only) must fall back to removeTrack + addTrack + new offer
    const v3: MockTrack = { id: 'v3', kind: 'video', stop: vi.fn() };
    manager.setLocalStream(new MockMediaStream([v3]) as unknown as MediaStream, '720p30');
    await flushMicrotasks();

    expect(sent.filter((m) => m.type === 'offer')).toHaveLength(2);
  });

  it('applies outbound video encoding parameters after handleAnswer resolves', async () => {
    const sent: ClientMessage[] = [];
    const manager = new RoomPeerManager({ send: (m) => sent.push(m) }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    manager.setInitialPeers(['peer-a']);
    const videoTrack: MockTrack = { id: 'v1', kind: 'video', stop: vi.fn() };
    manager.setLocalStream(new MockMediaStream([videoTrack]) as unknown as MediaStream, '720p15');
    await flushMicrotasks();

    const outboundPc = MockRTCPeerConnection.instances[0]!;
    let currentParams: RTCRtpSendParameters = {
      transactionId: 'tx-1',
      codecs: [],
      headerExtensions: [],
      rtcp: {},
      encodings: [{}],
    };
    const setParameters = vi.fn(async (next: RTCRtpSendParameters) => {
      currentParams = next;
    });
    (outboundPc as unknown as { getSenders: () => unknown[] }).getSenders = () => [
      {
        track: videoTrack,
        getParameters: () => currentParams,
        setParameters,
      },
    ];

    await manager.handleAnswer('peer-a', 'local-1', {
      type: 'answer',
      sdp: 'v=0\r\n',
    });

    expect(setParameters).toHaveBeenCalledTimes(1);
    expect(currentParams.degradationPreference).toBe('balanced');
    expect(currentParams.encodings[0]).toMatchObject({
      maxBitrate: 800_000,
      maxFramerate: 15,
      scaleResolutionDownBy: 1,
    });
  });

  it('applies lightweight video codec preferences on inbound video transceivers during handleOffer', async () => {
    const setCodecPreferences = vi.fn();
    vi.stubGlobal('RTCRtpReceiver', {
      getCapabilities: () => ({
        codecs: [
          { mimeType: 'video/AV1', clockRate: 90000 },
          { mimeType: 'video/H264', clockRate: 90000, sdpFmtpLine: 'profile-level-id=42e01f' },
          { mimeType: 'video/VP8', clockRate: 90000 },
        ],
        headerExtensions: [],
      }),
    });

    const sent: ClientMessage[] = [];
    const manager = new RoomPeerManager({ send: (m) => sent.push(m) }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    const offerPromise = manager.handleOffer('peer-a', 'peer-a', {
      type: 'offer',
      sdp: 'v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\n',
    });

    const inboundPc = MockRTCPeerConnection.instances[0]!;
    (inboundPc as unknown as { getTransceivers: () => unknown[] }).getTransceivers = () => [
      {
        sender: { track: null },
        receiver: { track: { id: 'rv1', kind: 'video' } },
        setCodecPreferences,
      },
    ];

    await offerPromise;

    expect(setCodecPreferences).toHaveBeenCalledTimes(1);
    const preferred = setCodecPreferences.mock.calls[0]![0] as RTCRtpCodec[];
    expect(preferred.map((c) => c.mimeType)).toEqual(['video/H264', 'video/VP8', 'video/AV1']);
  });

  it('recreates the outbound connection when ICE fails while still streaming', async () => {
    const sent: ClientMessage[] = [];
    const manager = new RoomPeerManager({ send: (m) => sent.push(m) }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    manager.setInitialPeers(['peer-a']);
    const videoTrack = { id: 'v1', kind: 'video' as const, stop: vi.fn(), enabled: true };
    manager.setLocalStream(new MockMediaStream([videoTrack]) as unknown as MediaStream);
    await flushMicrotasks();
    expect(sent.filter((m) => m.type === 'offer')).toHaveLength(1);

    const firstPc = MockRTCPeerConnection.instances[0]!;
    firstPc.connectionState = 'failed';
    firstPc.onconnectionstatechange?.();
    await flushMicrotasks();
    await flushMicrotasks();

    expect(MockRTCPeerConnection.instances).toHaveLength(2);
    expect(sent.filter((m) => m.type === 'offer')).toHaveLength(2);
    expect(firstPc.closed).toBe(true);
  });

  it('retries handleOffer once on a fresh connection when the stale one rejects the offer', async () => {
    const sent: ClientMessage[] = [];
    const manager = new RoomPeerManager({ send: (m) => sent.push(m) }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    const original = MockRTCPeerConnection.prototype.setRemoteDescription;
    let calls = 0;
    MockRTCPeerConnection.prototype.setRemoteDescription = async function (
      this: MockRTCPeerConnection,
      desc: { type: 'offer' | 'answer'; sdp: string },
    ) {
      calls += 1;
      if (calls === 1) throw new Error('stale connection');
      this.remoteDescription = desc;
    };
    try {
      await manager.handleOffer('peer-a', 'peer-a', { type: 'offer', sdp: 'v=0\r\n' });
    } finally {
      MockRTCPeerConnection.prototype.setRemoteDescription = original;
    }

    expect(calls).toBe(2);
    expect(MockRTCPeerConnection.instances).toHaveLength(2);
    expect(sent).toContainEqual(
      expect.objectContaining({
        type: 'answer',
        targetPeerId: 'peer-a',
        sdp: expect.objectContaining({ type: 'answer' }),
      }),
    );
  });

  it('reports local video track end but not intentional detach', async () => {
    const onLocalTrackEnded = vi.fn();
    const manager = new RoomPeerManager({ send: () => {} }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
      onLocalTrackEnded,
    });

    const videoTrack: MockTrack & { onended?: (() => void) | null } = {
      id: 'v1',
      kind: 'video',
      stop: vi.fn(),
    };
    const stream = new MockMediaStream([videoTrack]) as unknown as MediaStream;
    manager.setLocalStream(stream);

    videoTrack.onended?.();
    expect(onLocalTrackEnded).toHaveBeenCalledTimes(1);

    manager.detachLocalStream(stream);
    videoTrack.onended?.();
    expect(onLocalTrackEnded).toHaveBeenCalledTimes(1);
  });

  it('pauses only the hiding peer sender encoding, never the shared track or other peers', async () => {
    const manager = new RoomPeerManager({ send: () => {} }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    manager.setInitialPeers(['peer-a', 'peer-b']);
    const videoTrack = { id: 'v1', kind: 'video' as const, stop: vi.fn(), enabled: true };
    const audioTrack = { id: 'a1', kind: 'audio' as const, stop: vi.fn(), enabled: true };
    manager.setLocalStream(new MockMediaStream([videoTrack, audioTrack]) as unknown as MediaStream);
    await flushMicrotasks();
    await flushMicrotasks();

    // Both outbound PCs share the SAME track objects (like in a browser);
    // each has its own RTCRtpSender with independent parameters.
    const makeVideoSender = () => {
      let params: RTCRtpSendParameters = {
        transactionId: 'tx',
        codecs: [],
        headerExtensions: [],
        rtcp: {},
        encodings: [{ active: true }],
      };
      return {
        track: videoTrack,
        getParameters: () => params,
        setParameters: vi.fn(async (next: RTCRtpSendParameters) => {
          params = next;
        }),
      };
    };
    const senderA = makeVideoSender();
    const senderB = makeVideoSender();
    const pcA = MockRTCPeerConnection.instances[0]!;
    const pcB = MockRTCPeerConnection.instances[1]!;
    (pcA as unknown as { getSenders: () => unknown[] }).getSenders = () => [senderA];
    (pcB as unknown as { getSenders: () => unknown[] }).getSenders = () => [senderB];

    manager.handleReceiverState('peer-a', 'local-1', false);

    expect(senderA.setParameters).toHaveBeenCalledWith(
      expect.objectContaining({
        encodings: [expect.objectContaining({ active: false })],
      }),
    );
    expect(senderB.setParameters).not.toHaveBeenCalled();
    expect(videoTrack.enabled).toBe(true);
    expect(audioTrack.enabled).toBe(true);

    // Another peer unpausing must not affect peer-a's paused sender either.
    manager.handleReceiverState('peer-b', 'local-1', true);
    expect(senderA.setParameters).toHaveBeenCalledTimes(1);

    manager.handleReceiverState('peer-a', 'local-1', true);
    expect(senderA.setParameters).toHaveBeenLastCalledWith(
      expect.objectContaining({
        encodings: [expect.objectContaining({ active: true })],
      }),
    );
    expect(videoTrack.enabled).toBe(true);
  });

  it('reports errors instead of rejecting when an answer cannot be applied', async () => {
    const onError = vi.fn();
    const manager = new RoomPeerManager({ send: () => {} }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
      onError,
    });

    manager.setInitialPeers(['peer-a']);
    const videoTrack = { id: 'v1', kind: 'video' as const, stop: vi.fn() };
    manager.setLocalStream(new MockMediaStream([videoTrack]) as unknown as MediaStream);
    await flushMicrotasks();

    const pc = MockRTCPeerConnection.instances[0]!;
    pc.setRemoteDescription = async () => {
      throw new Error('invalid answer');
    };
    await manager.handleAnswer('peer-a', 'local-1', { type: 'answer', sdp: 'v=0\r\n' });
    expect(onError).toHaveBeenCalledWith('peer-a', expect.stringContaining('invalid answer'));
  });
  it('reports receiver pause changes via callback', () => {
    const onReceiverPausedChange = vi.fn();
    const manager = new RoomPeerManager({ send: () => {} }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
      onReceiverPausedChange,
    });
    manager.handleReceiverState('peer-x', 'local-1', false);
    expect(onReceiverPausedChange).toHaveBeenCalledWith('peer-x', false);
    manager.handleReceiverState('peer-x', 'local-1', true);
    expect(onReceiverPausedChange).toHaveBeenLastCalledWith('peer-x', true);
  });

  it('exposes effective outbound encoding scaled by peer count', async () => {
    const manager = new RoomPeerManager({ send: () => {} }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });
    manager.setInitialPeers(['peer-a', 'peer-b']);
    const videoTrack = { id: 'v1', kind: 'video' as const, stop: vi.fn() };
    manager.setLocalStream(new MockMediaStream([videoTrack]) as unknown as MediaStream, '1080p60');
    await flushMicrotasks();

    const effective = manager.getEffectiveOutboundEncoding();
    // 2 peers: 4_000_000 * 0.8 per computeOutboundVideoEncoding
    expect(effective.maxBitrate).toBe(3_200_000);
  });

  it('collects inbound video stats with deltas between polls', async () => {
    const manager = new RoomPeerManager({ send: () => {} }, 'local-1', {
      onRemoteStream: vi.fn(),
      onRemoteStreamRemoved: vi.fn(),
    });

    await manager.handleOffer('peer-a', 'peer-a', { type: 'offer', sdp: 'v=0\r\n' });
    const inboundPc = MockRTCPeerConnection.instances[0]!;
    const entry = (bytes: number, frames: number, lost: number, received: number) =>
      new Map([
        [
          'in-1',
          {
            type: 'inbound-rtp',
            kind: 'video',
            bytesReceived: bytes,
            framesDecoded: frames,
            packetsLost: lost,
            packetsReceived: received,
            frameWidth: 1920,
            frameHeight: 1080,
            jitter: 0.012,
            framesPerSecond: 30,
          },
        ],
      ]);
    const getStats = vi
      .fn()
      .mockResolvedValueOnce(entry(0, 0, 0, 0))
      .mockResolvedValueOnce(entry(750_000, 90, 10, 990));
    (inboundPc as unknown as { getStats: unknown }).getStats = getStats;

    const nowSpy = vi.spyOn(Date, 'now');
    nowSpy.mockReturnValueOnce(1000).mockReturnValueOnce(4000);
    try {
      const first = await manager.collectInboundVideoStats();
      expect(first['peer-a']).toMatchObject({ kbps: 0, fps: 30, width: 1920, height: 1080 });
      const second = await manager.collectInboundVideoStats();
      // 750_000 bytes in 3s = 2_000_000 bit/s; 90 frames/3s = 30fps; 10/1000 lost = 1%
      expect(second['peer-a']).toEqual({
        kbps: 2000,
        fps: 30,
        width: 1920,
        height: 1080,
        lossPct: 1,
        jitterMs: 12,
      });
    } finally {
      nowSpy.mockRestore();
    }
  });
});

describe('parseIceServers', () => {
  it('falls back to default STUN when unset or malformed', () => {
    expect(parseIceServers(undefined)).toEqual([
      { urls: 'stun:stun.l.google.com:19302' },
      { urls: 'stun:stun1.l.google.com:19302' },
    ]);
    expect(parseIceServers('not-json')).toHaveLength(2);
    expect(parseIceServers('[]')).toHaveLength(2);
    expect(parseIceServers('[{"urls":"http://example.com"}]')).toEqual(parseIceServers(undefined));
  });

  it('parses TURN entries with credentials', () => {
    const raw = JSON.stringify([
      { urls: 'stun:stun.example.com:3478' },
      {
        urls: ['turn:turn.example.com:3478?transport=udp', 'turns:turn.example.com:5349'],
        username: 'salinha',
        credential: 'secret',
      },
    ]);
    expect(parseIceServers(raw)).toEqual([
      { urls: ['stun:stun.example.com:3478'] },
      {
        urls: ['turn:turn.example.com:3478?transport=udp', 'turns:turn.example.com:5349'],
        username: 'salinha',
        credential: 'secret',
      },
    ]);
  });
});

describe('sortLightweightVideoCodecs', () => {
  it('prioritizes H.264 Baseline/Main, then other H.264, VP8, auxiliary, VP9, and AV1 last', () => {
    const codecs = [
      { mimeType: 'video/AV1', clockRate: 90000 },
      { mimeType: 'video/VP9', clockRate: 90000 },
      { mimeType: 'video/rtx', clockRate: 90000 },
      { mimeType: 'video/VP8', clockRate: 90000 },
      { mimeType: 'video/H264', clockRate: 90000, sdpFmtpLine: 'profile-level-id=64001f' },
      { mimeType: 'video/H264', clockRate: 90000, sdpFmtpLine: 'profile-level-id=42e01f' },
    ] as RTCRtpCodec[];

    const sorted = sortLightweightVideoCodecs(codecs);
    expect(sorted.map((c) => `${c.mimeType}:${c.sdpFmtpLine ?? ''}`)).toEqual([
      'video/H264:profile-level-id=42e01f',
      'video/H264:profile-level-id=64001f',
      'video/VP8:',
      'video/rtx:',
      'video/VP9:',
      'video/AV1:',
    ]);
  });
});

describe('computeOutboundVideoEncoding', () => {
  it('scales bitrate and resolution down as peer count increases', () => {
    expect(computeOutboundVideoEncoding('720p15', 1)).toEqual({
      maxBitrate: 800_000,
      maxFramerate: 15,
      scaleResolutionDownBy: 1,
      degradationPreference: 'balanced',
    });

    expect(computeOutboundVideoEncoding('720p30', 2)).toEqual({
      maxBitrate: 1_200_000,
      maxFramerate: 30,
      scaleResolutionDownBy: 1,
      degradationPreference: 'balanced',
    });

    expect(computeOutboundVideoEncoding('1080p30', 3)).toEqual({
      maxBitrate: 1_625_000,
      maxFramerate: 30,
      scaleResolutionDownBy: 1,
      degradationPreference: 'balanced',
    });

    expect(computeOutboundVideoEncoding('1080p60', 4)).toEqual({
      maxBitrate: 2_000_000,
      maxFramerate: 60,
      scaleResolutionDownBy: 1.5,
      degradationPreference: 'maintain-framerate',
    });
  });
});
