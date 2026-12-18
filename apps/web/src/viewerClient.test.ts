import { describe, expect, it, vi } from 'vitest';
import {
  ViewerClient,
  type IceCandidateLike,
  type IceServerLike,
  type PeerConnectionLike,
  type SessionDescriptionLike,
  type SocketLike,
} from './viewerClient.js';

class FakeSocket implements SocketLike {
  readyState = 1;
  sent: Array<Record<string, unknown>> = [];
  closedByClient = false;
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;

  send(data: string): void {
    this.sent.push(JSON.parse(data) as Record<string, unknown>);
  }

  close(): void {
    if (this.closedByClient) return;
    this.closedByClient = true;
    this.readyState = 3;
    this.onclose?.();
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  emitMessage(msg: unknown): void {
    this.onmessage?.({ data: typeof msg === 'string' ? msg : JSON.stringify(msg) });
  }
}

class FakePeerConnection implements PeerConnectionLike {
  events: string[] = [];
  candidates: IceCandidateLike[] = [];
  remoteDescription: SessionDescriptionLike | null = null;
  localDescription: SessionDescriptionLike | null = null;
  closed = false;
  connectionState = 'new';
  iceConnectionState = 'new';
  onicecandidate: ((event: { candidate: IceCandidateLike | null }) => void) | null = null;
  ontrack: ((event: { track: unknown; streams: unknown[] }) => void) | null = null;
  onconnectionstatechange: (() => void) | null = null;
  oniceconnectionstatechange: (() => void) | null = null;

  constructor(readonly iceServers: IceServerLike[]) {}

  async setRemoteDescription(description: SessionDescriptionLike): Promise<void> {
    this.remoteDescription = description;
    this.events.push('setRemote');
  }

  /** Quando definido, createAnswer aguarda este deferred (negociação lenta). */
  answerGate: Promise<SessionDescriptionLike> | null = null;

  async createAnswer(): Promise<SessionDescriptionLike> {
    this.events.push('createAnswer');
    if (this.answerGate) return this.answerGate;
    return { type: 'answer', sdp: 'v=0 fake-answer' };
  }

  async setLocalDescription(description: SessionDescriptionLike): Promise<void> {
    this.localDescription = description;
    this.events.push('setLocal');
  }

  async addIceCandidate(candidate: IceCandidateLike): Promise<void> {
    this.candidates.push(candidate);
    this.events.push('addIce');
  }

  close(): void {
    this.closed = true;
    this.events.push('close');
  }

  emitIce(candidate: IceCandidateLike | null): void {
    this.onicecandidate?.({ candidate });
  }

  emitTrack(track: unknown): void {
    this.ontrack?.({ track, streams: [{ atLeastOneTrack: true }] });
  }

  setConnectionState(state: string): void {
    this.connectionState = state;
    this.onconnectionstatechange?.();
  }

  setIceConnectionState(state: string): void {
    this.iceConnectionState = state;
    this.oniceconnectionstatechange?.();
  }
}

const STREAMER = 'streamer-1';

function makeClient(
  options: {
    reconnectDelayMs?: number;
    keepaliveIntervalMs?: number;
    connectTimeoutMs?: number;
    configurePc?: (pc: FakePeerConnection, index: number) => void;
  } = {},
) {
  const sockets: FakeSocket[] = [];
  const pcs: FakePeerConnection[] = [];
  const errors: Array<[string, string]> = [];
  const statuses: string[] = [];
  const peersUpdates: unknown[] = [];
  const streams: Array<{ peerId: string; streamPeerId: string }> = [];
  const ended: Array<[string, string]> = [];

  const client = new ViewerClient({
    url: 'wss://signaling.example.com',
    iceServers: [{ urls: ['stun:stun.cloudflare.com:3478'] }],
    createSocket: () => {
      const socket = new FakeSocket();
      sockets.push(socket);
      return socket;
    },
    createPeerConnection: (iceServers) => {
      const pc = new FakePeerConnection(iceServers);
      options.configurePc?.(pc, pcs.length);
      pcs.push(pc);
      return pc;
    },
    onStatus: (status) => statuses.push(status),
    onError: (code, message) => errors.push([code, message]),
    onPeers: (peers) => peersUpdates.push(peers),
    onStream: ({ peerId, streamPeerId }) => streams.push({ peerId, streamPeerId }),
    onStreamEnded: (peerId, streamPeerId) => ended.push([peerId, streamPeerId]),
    reconnectDelayMs: options.reconnectDelayMs,
    connectTimeoutMs: options.connectTimeoutMs,
    keepaliveIntervalMs: options.keepaliveIntervalMs,
  });

  return { client, sockets, pcs, errors, statuses, peersUpdates, streams, ended };
}

async function flush(): Promise<void> {
  for (let i = 0; i < 5; i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}

function joinAndConnect(harness: ReturnType<typeof makeClient>): FakeSocket {
  harness.client.connect({ roomCode: 'abc123', displayName: '  Convidado  ' });
  const socket = harness.sockets[0]!;
  socket.open();
  socket.emitMessage({
    type: 'room-joined',
    roomCode: 'ABC123',
    peerId: 'viewer-1',
    displayName: 'Convidado',
    peers: [{ peerId: STREAMER, displayName: 'Eu', isStreaming: true }],
  });
  return socket;
}

describe('ViewerClient', () => {
  it('envia join-room normalizado ao abrir o socket', () => {
    const harness = makeClient();
    harness.client.connect({ roomCode: ' abc123 ', displayName: 'Convidado', password: 'segredo' });
    const socket = harness.sockets[0]!;
    socket.open();

    expect(socket.sent).toEqual([
      {
        type: 'join-room',
        roomCode: 'ABC123',
        displayName: 'Convidado',
        password: 'segredo',
        protocolVersion: 1,
      },
    ]);
  });

  it('responde ao offer do transmissor e retransmite o ICE local', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);

    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    expect(harness.pcs).toHaveLength(1);
    const pc = harness.pcs[0]!;
    expect(pc.iceServers).toEqual([{ urls: ['stun:stun.cloudflare.com:3478'] }]);
    expect(pc.remoteDescription).toEqual({ type: 'offer', sdp: 'v=0 offer-sdp' });

    const answer = socket.sent.find((msg) => msg.type === 'answer');
    expect(answer).toEqual({
      type: 'answer',
      targetPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'answer', sdp: 'v=0 fake-answer' },
    });

    pc.emitIce({
      candidate: 'candidate:1 1 udp 1 127.0.0.1 9 typ host',
      sdpMid: '0',
      sdpMLineIndex: 0,
    });
    pc.emitIce(null);
    const ice = socket.sent.filter((msg) => msg.type === 'ice-candidate');
    expect(ice).toEqual([
      {
        type: 'ice-candidate',
        targetPeerId: STREAMER,
        streamPeerId: STREAMER,
        candidate: {
          candidate: 'candidate:1 1 udp 1 127.0.0.1 9 typ host',
          sdpMid: '0',
          sdpMLineIndex: 0,
        },
      },
    ]);
  });

  it('expoe tracks recebidas via onStream', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    harness.pcs[0]!.emitTrack({ kind: 'video' });
    expect(harness.streams).toEqual([{ peerId: STREAMER, streamPeerId: STREAMER }]);
  });

  it('aplica ICE remoto que chegou antes do offer, apos setRemoteDescription', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);

    socket.emitMessage({
      type: 'ice-candidate',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      candidate: { candidate: 'candidate:early', sdpMid: '0', sdpMLineIndex: 0 },
    });
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    const pc = harness.pcs[0]!;
    expect(pc.candidates).toEqual([
      { candidate: 'candidate:early', sdpMid: '0', sdpMLineIndex: 0 },
    ]);
    expect(pc.events.indexOf('addIce')).toBeGreaterThan(pc.events.indexOf('setRemote'));
    expect(pc.events.indexOf('addIce')).toBeLessThan(pc.events.indexOf('createAnswer'));
  });

  it('ignora offer cujo streamPeerId difere do remetente (paridade Rust)', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);

    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: 'outro-peer',
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    expect(harness.pcs).toHaveLength(0);
  });

  it('envia receiver-state ao pausar/retomar uma transmissao', () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);
    socket.sent.length = 0;

    harness.client.setReceiving(STREAMER, false);
    harness.client.setReceiving(STREAMER, true);

    expect(socket.sent).toEqual([
      { type: 'receiver-state', targetPeerId: STREAMER, streamPeerId: STREAMER, receiving: false },
      { type: 'receiver-state', targetPeerId: STREAMER, streamPeerId: STREAMER, receiving: true },
    ]);
  });

  it('encerra a sessao quando a transmissao para (peer-stream-state false)', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    socket.emitMessage({ type: 'peer-stream-state', peerId: STREAMER, isStreaming: false });

    expect(harness.pcs[0]!.closed).toBe(true);
    expect(harness.ended).toEqual([[STREAMER, STREAMER]]);
  });

  it('remove peer e encerra sessoes quando ele sai da sala', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    socket.emitMessage({ type: 'peer-left', peerId: STREAMER });

    expect(harness.pcs[0]!.closed).toBe(true);
    expect(harness.client.getPeerList()).toEqual([]);
    expect(harness.peersUpdates.at(-1)).toEqual([]);
  });

  it('ignora mensagens brutas invalidas sem derrubar a sessao', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);

    socket.emitMessage('isso nao e json');
    socket.emitMessage('{"type":"desconhecido"}');
    await flush();

    expect(harness.errors).toEqual([]);
    expect(harness.pcs).toHaveLength(0);
  });

  it('reconecta e reentra na sala apos queda inesperada do socket', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient();
      const socket = joinAndConnect(harness);
      socket.close();

      expect(harness.statuses).toContain('disconnected');
      vi.advanceTimersByTime(3_000);
      expect(harness.sockets).toHaveLength(2);

      const rejoined = harness.sockets[1]!;
      rejoined.open();
      expect(rejoined.sent[0]).toMatchObject({ type: 'join-room', roomCode: 'ABC123' });
    } finally {
      vi.useRealTimers();
    }
  });

  it('nao reconecta apos erro fatal de sala (ROOM_ENDED)', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient();
      const socket = joinAndConnect(harness);

      socket.emitMessage({ type: 'error', code: 'ROOM_ENDED', message: 'A sala foi encerrada.' });
      expect(harness.errors).toEqual([['ROOM_ENDED', 'A sala foi encerrada.']]);
      expect(harness.statuses).toContain('error');

      socket.close();
      vi.advanceTimersByTime(10_000);
      expect(harness.sockets).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('disconnect envia leave-room, fecha sessoes e nao reconecta', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient();
      const socket = joinAndConnect(harness);

      harness.client.disconnect();

      expect(socket.sent.filter((msg) => msg.type === 'leave-room')).toEqual([
        { type: 'leave-room' },
      ]);
      expect(socket.closedByClient).toBe(true);
      expect(harness.statuses).toContain('left');

      vi.advanceTimersByTime(10_000);
      expect(harness.sockets).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('negociação substituída não emite sinais/callbacks obsoletos nem derruba a nova', async () => {
    let resolveStaleAnswer: (desc: SessionDescriptionLike) => void = () => undefined;
    const staleGate = new Promise<SessionDescriptionLike>((resolve) => {
      resolveStaleAnswer = resolve;
    });
    const harness = makeClient({
      configurePc: (pc, index) => {
        if (index === 0) pc.answerGate = staleGate;
      },
    });
    const socket = joinAndConnect(harness);

    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-1' },
    });
    await flush();

    // Segunda oferta (retry do transmissor) antes de a primeira concluir.
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-2' },
    });
    await flush();

    resolveStaleAnswer({ type: 'answer', sdp: 'v=0 stale-answer' });
    await flush();

    const answers = socket.sent.filter((msg) => msg.type === 'answer');
    expect(answers).toHaveLength(1);
    expect(answers[0]).toMatchObject({ sdp: { type: 'answer', sdp: 'v=0 fake-answer' } });
    expect(harness.ended).toEqual([]);
    expect(harness.errors).toEqual([]);

    harness.pcs[0]!.emitIce({ candidate: 'candidate:stale', sdpMid: '0', sdpMLineIndex: 0 });
    harness.pcs[0]!.emitTrack({ kind: 'video' });
    await flush();
    expect(socket.sent.filter((msg) => msg.type === 'ice-candidate')).toEqual([]);
    expect(harness.streams).toEqual([]);
  });

  it('limita a fila de ICE antecipado em 64 candidatos', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);

    for (let i = 0; i < 100; i += 1) {
      socket.emitMessage({
        type: 'ice-candidate',
        fromPeerId: STREAMER,
        streamPeerId: STREAMER,
        candidate: { candidate: `candidate:${i}`, sdpMid: '0', sdpMLineIndex: 0 },
      });
    }
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    const candidates = harness.pcs[0]!.candidates;
    expect(candidates).toHaveLength(64);
    expect(candidates[0]?.candidate).toBe('candidate:0');
    expect(candidates.at(-1)?.candidate).toBe('candidate:63');
  });

  it('descarta ICE antecipado quando o peer sai da sala', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);

    socket.emitMessage({
      type: 'ice-candidate',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      candidate: { candidate: 'candidate:early', sdpMid: '0', sdpMLineIndex: 0 },
    });
    socket.emitMessage({ type: 'peer-left', peerId: STREAMER });
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    expect(harness.pcs[0]!.candidates).toEqual([]);
  });

  it('keepalive reenvia stream-state periodicamente', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient({ keepaliveIntervalMs: 240_000 });
      const socket = joinAndConnect(harness);
      socket.sent.length = 0;

      vi.advanceTimersByTime(240_000);
      expect(socket.sent).toContainEqual({ type: 'stream-state', isStreaming: false });

      harness.client.disconnect();
    } finally {
      vi.useRealTimers();
    }
  });

  it('traduz exceção do construtor de socket em erro tratado', () => {
    const errors: Array<[string, string]> = [];
    const statuses: string[] = [];
    const client = new ViewerClient({
      url: 'wss://sala.example.com',
      iceServers: [],
      createSocket: () => {
        throw new Error('bad url');
      },
      createPeerConnection: () => {
        throw new Error('não deveria ser chamado');
      },
      onError: (code, message) => errors.push([code, message]),
      onStatus: (status) => statuses.push(status),
    });

    expect(() => client.connect({ roomCode: 'ABC123' })).not.toThrow();
    expect(errors).toEqual([['INVALID_SIGNALING_URL', expect.any(String)]]);
    expect(statuses).toContain('error');
  });

  it('reconexão usa backoff exponencial e reseta ao entrar na sala', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient();
      harness.client.connect({ roomCode: 'ABC123' });
      const s1 = harness.sockets[0]!;
      s1.open();
      s1.close();

      vi.advanceTimersByTime(2_300);
      expect(harness.sockets).toHaveLength(2);

      harness.sockets[1]!.close();
      vi.advanceTimersByTime(2_300);
      expect(harness.sockets).toHaveLength(2); // 2ª tentativa espera ~4s
      vi.advanceTimersByTime(2_300);
      expect(harness.sockets).toHaveLength(3);

      const s3 = harness.sockets[2]!;
      s3.open();
      s3.emitMessage({
        type: 'room-joined',
        roomCode: 'ABC123',
        peerId: 'viewer-1',
        displayName: 'Viewer',
        peers: [],
      });
      s3.close();
      vi.advanceTimersByTime(2_300);
      expect(harness.sockets).toHaveLength(4); // resetou para ~2s
    } finally {
      vi.useRealTimers();
    }
  });

  it('watchdog fecha o socket se open+join não completarem no prazo', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient({ connectTimeoutMs: 5_000 });
      harness.client.connect({ roomCode: 'ABC123' });
      const s1 = harness.sockets[0]!;
      s1.open();

      vi.advanceTimersByTime(5_000);
      expect(s1.closedByClient).toBe(true);
      expect(harness.statuses).toContain('disconnected');

      vi.advanceTimersByTime(3_000);
      expect(harness.sockets).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it('erro antes do room-joined é terminal (sem reconexão)', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient();
      harness.client.connect({ roomCode: 'ABC123' });
      const s1 = harness.sockets[0]!;
      s1.open();
      s1.emitMessage({
        type: 'error',
        code: 'INVALID_MESSAGE',
        message: 'Invalid signaling message',
      });

      expect(harness.statuses).toContain('error');
      expect(s1.closedByClient).toBe(true);
      vi.advanceTimersByTime(60_000);
      expect(harness.sockets).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('erro não-fatal depois do join apenas reporta, sem derrubar a sessão', () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);

    socket.emitMessage({
      type: 'error',
      code: 'RATE_LIMITED',
      message: 'Muitas mensagens em pouco tempo.',
    });

    expect(harness.errors).toEqual([['RATE_LIMITED', 'Muitas mensagens em pouco tempo.']]);
    expect(harness.statuses.at(-1)).toBe('connected');
    expect(socket.closedByClient).toBe(false);
  });

  it('reconnectNow reconecta na hora e é no-op se já houver socket', () => {
    vi.useFakeTimers();
    try {
      const harness = makeClient();
      harness.client.connect({ roomCode: 'ABC123' });
      const s1 = harness.sockets[0]!;
      s1.open();
      s1.close();

      harness.client.reconnectNow();
      expect(harness.sockets).toHaveLength(2);

      harness.client.reconnectNow();
      expect(harness.sockets).toHaveLength(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it('falha de conexão da mídia encerra a sessão e reporta MEDIA_FAILED', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    harness.pcs[0]!.setConnectionState('failed');

    expect(harness.pcs[0]!.closed).toBe(true);
    expect(harness.ended).toEqual([[STREAMER, STREAMER]]);
    expect(harness.errors).toEqual([['MEDIA_FAILED', expect.any(String)]]);
  });

  it('falha de ICE (mesmo sem connectionState=failed) também reporta MEDIA_FAILED', async () => {
    const harness = makeClient();
    const socket = joinAndConnect(harness);
    socket.emitMessage({
      type: 'offer',
      fromPeerId: STREAMER,
      streamPeerId: STREAMER,
      sdp: { type: 'offer', sdp: 'v=0 offer-sdp' },
    });
    await flush();

    harness.pcs[0]!.setIceConnectionState('failed');

    expect(harness.pcs[0]!.closed).toBe(true);
    expect(harness.ended).toEqual([[STREAMER, STREAMER]]);
    expect(harness.errors).toEqual([['MEDIA_FAILED', expect.any(String)]]);
  });
});
