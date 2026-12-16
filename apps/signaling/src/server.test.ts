import { afterEach, describe, expect, it } from 'vitest';
import WebSocket from 'ws';
import {
  MAX_PARTICIPANTS,
  PROTOCOL_VERSION,
  parseServerMessage,
  type ServerMessage,
} from '@p2p/shared';
import { createSignalingServer, type SignalingServerHandle } from './server.js';

function connectClient(port: number): Promise<WebSocket> {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}`);
    ws.once('open', () => resolve(ws));
    ws.once('error', reject);
  });
}

function nextMessage(ws: WebSocket): Promise<ServerMessage> {
  return new Promise((resolve, reject) => {
    ws.once('message', (data) => {
      const parsed = parseServerMessage(data.toString('utf8'));
      if (!parsed) {
        reject(new Error('Invalid server message'));
        return;
      }
      resolve(parsed);
    });
  });
}

describe('signaling server', () => {
  const handles: SignalingServerHandle[] = [];
  const sockets: WebSocket[] = [];

  async function fetchHealthzCounts(port: number): Promise<{ rooms: number; peers: number }> {
    const res = await fetch(`http://127.0.0.1:${port}/healthz`);
    const json = (await res.json()) as { rooms: number; peers: number };
    return { rooms: json.rooms, peers: json.peers };
  }

  /** Espera até counts ficarem ≤ ao teto (ex.: probe desconectou; outros peers podem sair antes). */
  async function waitForHealthzAtMost(
    port: number,
    max: { rooms: number; peers: number },
    timeoutMs: number,
  ): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    for (let attempt = 0; ; attempt++) {
      const counts = await fetchHealthzCounts(port);
      if (counts.rooms <= max.rooms && counts.peers <= max.peers) {
        return;
      }
      if (Date.now() >= deadline) {
        throw new Error(
          `healthz timeout: wanted rooms<=${max.rooms} peers<=${max.peers}, got ${counts.rooms}/${counts.peers}`,
        );
      }
      if (attempt > 0) {
        await new Promise((r) => setTimeout(r, 15));
      }
    }
  }

  async function waitForHealthzCounts(
    port: number,
    want: { rooms: number; peers: number },
    timeoutMs: number,
  ): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    for (let attempt = 0; ; attempt++) {
      const counts = await fetchHealthzCounts(port);
      if (counts.rooms === want.rooms && counts.peers === want.peers) {
        return;
      }
      if (Date.now() >= deadline) {
        throw new Error(
          `healthz timeout: wanted rooms=${want.rooms} peers=${want.peers}, got ${counts.rooms}/${counts.peers}`,
        );
      }
      if (attempt > 0) {
        await new Promise((r) => setTimeout(r, 15));
      }
    }
  }

  const joinRetryErrorCodes = new Set(['ROOM_ENDED', 'ROOM_FULL', 'RATE_LIMITED'] as const);

  /** Aguarda até `join-room` retornar `room-joined` (ex.: após tombstone TTL). */
  async function waitForRoomJoin(
    port: number,
    roomCode: string,
    options: {
      timeoutMs?: number;
      displayName?: string;
      /** Re-tenta até o join satisfazer (ex.: sala recriada vazia após teardown). */
      accept?: (joined: Extract<ServerMessage, { type: 'room-joined' }>) => boolean;
    } = {},
  ): Promise<Extract<ServerMessage, { type: 'room-joined' }>> {
    const timeoutMs = options.timeoutMs ?? 2_000;
    const accept = options.accept ?? (() => true);
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const remainingMs = () => Math.max(0, deadline - Date.now());
      const baseline = await fetchHealthzCounts(port);
      const joiner = await connectClient(port);
      sockets.push(joiner);
      const joinedPromise = nextMessage(joiner);
      joiner.send(
        JSON.stringify({
          type: 'join-room',
          roomCode,
          ...(options.displayName ? { displayName: options.displayName } : {}),
        }),
      );
      const joined = await joinedPromise;
      if (joined.type === 'room-joined') {
        if (accept(joined)) {
          return joined;
        }
        joiner.close();
        await waitForHealthzAtMost(port, baseline, remainingMs());
        continue;
      }
      if (joined.type === 'error' && joinRetryErrorCodes.has(joined.code)) {
        joiner.close();
        await waitForHealthzAtMost(port, baseline, remainingMs());
        await new Promise((r) => setTimeout(r, 15));
        continue;
      }
      throw new Error(`unexpected message while waiting for join: ${JSON.stringify(joined)}`);
    }
    throw new Error(`timed out waiting to join room ${roomCode}`);
  }

  const expectRecreatedEmptyRoom = (
    joined: Extract<ServerMessage, { type: 'room-joined' }>,
  ): boolean => joined.peers.length === 0;

  afterEach(async () => {
    for (const s of sockets) {
      if (s.readyState === WebSocket.OPEN) s.close();
    }
    sockets.length = 0;
    for (const h of handles) {
      await h.close();
    }
    handles.length = 0;
  });

  it('creates a room, lets multiple participants join with existing peer list, and broadcasts peer-joined', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const p1 = await connectClient(srv.port);
    sockets.push(p1);
    const createdPromise = nextMessage(p1);
    p1.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    expect(created).toEqual({
      type: 'room-created',
      roomCode: expect.any(String),
      peerId: expect.any(String),
      displayName: 'Alice',
      protocolVersion: PROTOCOL_VERSION,
    });
    if (created.type !== 'room-created') return;

    const p2 = await connectClient(srv.port);
    sockets.push(p2);
    const p1Joined2Promise = nextMessage(p1);
    const p2JoinedPromise = nextMessage(p2);
    p2.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode, displayName: 'Bob' }));

    const p2Joined = await p2JoinedPromise;
    const p1Joined2 = await p1Joined2Promise;
    expect(p2Joined).toEqual({
      type: 'room-joined',
      roomCode: created.roomCode,
      peerId: expect.any(String),
      displayName: 'Bob',
      peers: [{ peerId: created.peerId, displayName: 'Alice', isStreaming: false }],
      protocolVersion: PROTOCOL_VERSION,
    });
    if (p2Joined.type !== 'room-joined') return;
    expect(p1Joined2).toEqual({
      type: 'peer-joined',
      peer: { peerId: p2Joined.peerId, displayName: 'Bob', isStreaming: false },
    });

    const p3 = await connectClient(srv.port);
    sockets.push(p3);
    const p1Joined3Promise = nextMessage(p1);
    const p2Joined3Promise = nextMessage(p2);
    const p3JoinedPromise = nextMessage(p3);
    p3.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));

    const [p3Joined, p1Joined3, p2Joined3] = await Promise.all([
      p3JoinedPromise,
      p1Joined3Promise,
      p2Joined3Promise,
    ]);
    expect(p3Joined).toEqual({
      type: 'room-joined',
      roomCode: created.roomCode,
      peerId: expect.any(String),
      displayName: 'Participante 1',
      peers: [
        { peerId: created.peerId, displayName: 'Alice', isStreaming: false },
        { peerId: p2Joined.peerId, displayName: 'Bob', isStreaming: false },
      ],
      protocolVersion: PROTOCOL_VERSION,
    });
    if (p3Joined.type !== 'room-joined') return;
    expect(p1Joined3).toEqual({
      type: 'peer-joined',
      peer: { peerId: p3Joined.peerId, displayName: 'Participante 1', isStreaming: false },
    });
    expect(p2Joined3).toEqual({
      type: 'peer-joined',
      peer: { peerId: p3Joined.peerId, displayName: 'Participante 1', isStreaming: false },
    });
  });

  it('broadcasts stream-state from any participant and relays bidirectional offers/answers/ICE by streamPeerId', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const p1 = await connectClient(srv.port);
    sockets.push(p1);
    const createdPromise = nextMessage(p1);
    p1.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');

    const p2 = await connectClient(srv.port);
    sockets.push(p2);
    const p1SawP2Promise = nextMessage(p1);
    const p2JoinedPromise = nextMessage(p2);
    p2.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode, displayName: 'Bob' }));
    const [p2Joined] = await Promise.all([p2JoinedPromise, p1SawP2Promise]);
    if (p2Joined.type !== 'room-joined') throw new Error('Expected room-joined');

    // Joiner (p2) starts streaming too
    const p1StreamStatePromise = nextMessage(p1);
    p2.send(JSON.stringify({ type: 'stream-state', isStreaming: true }));
    expect(await p1StreamStatePromise).toEqual({
      type: 'peer-stream-state',
      peerId: p2Joined.peerId,
      isStreaming: true,
    });

    // Reenvio do mesmo stream-state (keepalive do cliente) não deve gerar novo
    // broadcast: a próxima mensagem do p1 tem de ser o offer abaixo.
    const p1OfferAfterDuplicate = nextMessage(p1);
    p2.send(JSON.stringify({ type: 'stream-state', isStreaming: true }));
    p2.send(
      JSON.stringify({
        type: 'offer',
        targetPeerId: created.peerId,
        streamPeerId: p2Joined.peerId,
        sdp: { type: 'offer', sdp: 'v=0\r\no=- 3 3 IN IP4 127.0.0.1\r\n' },
      }),
    );
    expect(await p1OfferAfterDuplicate).toEqual({
      type: 'offer',
      fromPeerId: p2Joined.peerId,
      streamPeerId: p2Joined.peerId,
      sdp: { type: 'offer', sdp: 'v=0\r\no=- 3 3 IN IP4 127.0.0.1\r\n' },
    });

    // Late joiner (p3) sees p2.isStreaming === true immediately
    const p3 = await connectClient(srv.port);
    sockets.push(p3);
    const p1SawP3Promise = nextMessage(p1);
    const p2SawP3Promise = nextMessage(p2);
    const p3JoinedPromise = nextMessage(p3);
    p3.send(
      JSON.stringify({ type: 'join-room', roomCode: created.roomCode, displayName: 'Carol' }),
    );
    const [p3Joined] = await Promise.all([p3JoinedPromise, p1SawP3Promise, p2SawP3Promise]);
    expect(p3Joined).toMatchObject({
      type: 'room-joined',
      peers: [
        { peerId: created.peerId, isStreaming: false },
        { peerId: p2Joined.peerId, isStreaming: true },
      ],
    });

    // Simultaneous bidirectional offers with distinct streamPeerId
    const p1OfferToP2 = nextMessage(p2);
    const p2OfferToP1 = nextMessage(p1);
    p1.send(
      JSON.stringify({
        type: 'offer',
        targetPeerId: p2Joined.peerId,
        streamPeerId: created.peerId,
        sdp: { type: 'offer', sdp: 'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n' },
      }),
    );
    p2.send(
      JSON.stringify({
        type: 'offer',
        targetPeerId: created.peerId,
        streamPeerId: p2Joined.peerId,
        sdp: { type: 'offer', sdp: 'v=0\r\no=- 2 2 IN IP4 127.0.0.1\r\n' },
      }),
    );

    expect(await p1OfferToP2).toEqual({
      type: 'offer',
      fromPeerId: created.peerId,
      streamPeerId: created.peerId,
      sdp: { type: 'offer', sdp: 'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n' },
    });
    expect(await p2OfferToP1).toEqual({
      type: 'offer',
      fromPeerId: p2Joined.peerId,
      streamPeerId: p2Joined.peerId,
      sdp: { type: 'offer', sdp: 'v=0\r\no=- 2 2 IN IP4 127.0.0.1\r\n' },
    });

    // Answer & ICE candidate for p2's stream
    const p2AnswerFromP1 = nextMessage(p2);
    p1.send(
      JSON.stringify({
        type: 'answer',
        targetPeerId: p2Joined.peerId,
        streamPeerId: p2Joined.peerId,
        sdp: { type: 'answer', sdp: 'v=0\r\no=- 3 3 IN IP4 127.0.0.1\r\n' },
      }),
    );
    expect(await p2AnswerFromP1).toEqual({
      type: 'answer',
      fromPeerId: created.peerId,
      streamPeerId: p2Joined.peerId,
      sdp: { type: 'answer', sdp: 'v=0\r\no=- 3 3 IN IP4 127.0.0.1\r\n' },
    });

    const p1IceFromP2 = nextMessage(p1);
    p2.send(
      JSON.stringify({
        type: 'ice-candidate',
        targetPeerId: created.peerId,
        streamPeerId: p2Joined.peerId,
        candidate: { candidate: 'candidate:1 1 UDP 123', sdpMid: '0', sdpMLineIndex: 0 },
      }),
    );
    expect(await p1IceFromP2).toEqual({
      type: 'ice-candidate',
      fromPeerId: p2Joined.peerId,
      streamPeerId: p2Joined.peerId,
      candidate: { candidate: 'candidate:1 1 UDP 123', sdpMid: '0', sdpMLineIndex: 0 },
    });
  });

  it('rejects spoofed streamPeerId and stream-state outside a room', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const p1 = await connectClient(srv.port);
    sockets.push(p1);
    const notInRoomErrPromise = nextMessage(p1);
    p1.send(JSON.stringify({ type: 'stream-state', isStreaming: true }));
    expect(await notInRoomErrPromise).toEqual({
      type: 'error',
      code: 'NOT_IN_ROOM',
      message: expect.any(String),
    });

    const createdPromise = nextMessage(p1);
    p1.send(JSON.stringify({ type: 'create-room' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');

    const p2 = await connectClient(srv.port);
    sockets.push(p2);
    const p1SawP2 = nextMessage(p1);
    const p2JoinedPromise = nextMessage(p2);
    p2.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    const [p2Joined] = await Promise.all([p2JoinedPromise, p1SawP2]);
    if (p2Joined.type !== 'room-joined') throw new Error('Expected room-joined');

    const spoofOfferErr = nextMessage(p1);
    p1.send(
      JSON.stringify({
        type: 'offer',
        targetPeerId: p2Joined.peerId,
        streamPeerId: p2Joined.peerId,
        sdp: { type: 'offer', sdp: 'v=0...' },
      }),
    );
    expect(await spoofOfferErr).toEqual({
      type: 'error',
      code: 'INVALID_STREAM_PEER',
      message: expect.any(String),
    });
  });

  it('enforces MAX_PARTICIPANTS and keeps room alive when creator leaves until last participant leaves', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const host = await connectClient(srv.port);
    sockets.push(host);
    const createdPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'create-room' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');

    const joiners: WebSocket[] = [];
    for (let i = 1; i < MAX_PARTICIPANTS; i++) {
      const p = await connectClient(srv.port);
      sockets.push(p);
      joiners.push(p);
      const joinedPromise = nextMessage(p);
      p.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
      const joined = await joinedPromise;
      expect(joined.type).toBe('room-joined');
    }

    // 8th participant should get ROOM_FULL
    const extra = await connectClient(srv.port);
    sockets.push(extra);
    const errPromise = nextMessage(extra);
    extra.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    expect(await errPromise).toEqual({
      type: 'error',
      code: 'ROOM_FULL',
      message: expect.any(String),
    });

    // Creator leaves: remaining participants receive peer-left, room stays alive
    const peerLeftPromise = nextMessage(joiners[0]!);
    host.close();
    expect(await peerLeftPromise).toEqual({
      type: 'peer-left',
      peerId: created.peerId,
    });

    // Now a new participant can join the freed slot
    const newJoiner = await connectClient(srv.port);
    sockets.push(newJoiner);
    const newJoinedPromise = nextMessage(newJoiner);
    newJoiner.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    expect((await newJoinedPromise).type).toBe('room-joined');

    // Close all remaining participants -> room is deleted, and rejoining recreates it cleanly
    for (const j of joiners) {
      j.close();
    }
    newJoiner.close();

    const recreated = await waitForRoomJoin(srv.port, created.roomCode, {
      accept: (j) => expectRecreatedEmptyRoom(j) && j.displayName === 'Participante 1',
    });
    expect(recreated).toEqual({
      type: 'room-joined',
      roomCode: created.roomCode,
      peerId: expect.any(String),
      displayName: 'Participante 1',
      peers: [],
      protocolVersion: PROTOCOL_VERSION,
    });
  });

  it('auto-creates a room on join-room with a custom permanent code and lets friends join the same room', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const p1 = await connectClient(srv.port);
    sockets.push(p1);
    const p1JoinedPromise = nextMessage(p1);
    p1.send(JSON.stringify({ type: 'join-room', roomCode: 'salinha-amigos', displayName: 'Link' }));
    const p1Joined = await p1JoinedPromise;
    expect(p1Joined).toEqual({
      type: 'room-joined',
      roomCode: 'SALINHA-AMIGOS',
      peerId: expect.any(String),
      displayName: 'Link',
      peers: [],
      protocolVersion: PROTOCOL_VERSION,
    });
    if (p1Joined.type !== 'room-joined') return;

    const p2 = await connectClient(srv.port);
    sockets.push(p2);
    const p1SawP2Promise = nextMessage(p1);
    const p2JoinedPromise = nextMessage(p2);
    p2.send(
      JSON.stringify({ type: 'join-room', roomCode: 'SALINHA-AMIGOS', displayName: 'Amigo' }),
    );
    const [p2Joined, p1SawP2] = await Promise.all([p2JoinedPromise, p1SawP2Promise]);
    expect(p2Joined).toEqual({
      type: 'room-joined',
      roomCode: 'SALINHA-AMIGOS',
      peerId: expect.any(String),
      displayName: 'Amigo',
      peers: [{ peerId: p1Joined.peerId, displayName: 'Link', isStreaming: false }],
      protocolVersion: PROTOCOL_VERSION,
    });
    expect(p1SawP2).toEqual({
      type: 'peer-joined',
      peer: {
        peerId: (p2Joined as { peerId: string }).peerId,
        displayName: 'Amigo',
        isStreaming: false,
      },
    });

    p1.close();
    p2.close();

    const p3Joined = await waitForRoomJoin(srv.port, 'salinha-amigos', {
      accept: (j) => expectRecreatedEmptyRoom(j) && j.displayName === 'Participante 1',
    });
    expect(p3Joined).toEqual({
      type: 'room-joined',
      roomCode: 'SALINHA-AMIGOS',
      peerId: expect.any(String),
      displayName: 'Participante 1',
      peers: [],
      protocolVersion: PROTOCOL_VERSION,
    });
  });

  it('sends WebSocket ping keep-alives and terminates unresponsive clients', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1', { heartbeatIntervalMs: 40 });
    handles.push(srv);

    const healthy = await connectClient(srv.port);
    sockets.push(healthy);
    let pingsReceived = 0;
    healthy.on('ping', () => {
      pingsReceived += 1;
    });

    const createdPromise = nextMessage(healthy);
    healthy.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');

    const unresponsive = new WebSocket(`ws://127.0.0.1:${srv.port}`, { autoPong: false });
    sockets.push(unresponsive);
    await new Promise<void>((resolve, reject) => {
      unresponsive.once('open', () => resolve());
      unresponsive.once('error', reject);
    });

    const healthySawJoin = nextMessage(healthy);
    const unresponsiveJoined = nextMessage(unresponsive);
    unresponsive.send(
      JSON.stringify({ type: 'join-room', roomCode: created.roomCode, displayName: 'Ghost' }),
    );
    const [joined] = await Promise.all([unresponsiveJoined, healthySawJoin]);
    if (joined.type !== 'room-joined') throw new Error('Expected room-joined');

    const peerLeftPromise = nextMessage(healthy);
    const unresponsiveClosed = new Promise<void>((resolve) => {
      unresponsive.once('close', () => resolve());
    });

    const [peerLeft] = await Promise.all([peerLeftPromise, unresponsiveClosed]);
    expect(peerLeft).toEqual({
      type: 'peer-left',
      peerId: joined.peerId,
    });
    expect(healthy.readyState).toBe(WebSocket.OPEN);
    expect(pingsReceived).toBeGreaterThanOrEqual(2);
  });

  it('enforces room password on join and on auto-create, accepting the correct password', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const host = await connectClient(srv.port);
    sockets.push(host);
    const createdPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'create-room', displayName: 'Host', password: 'segredo123' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');
    expect(created.protocolVersion).toBe(PROTOCOL_VERSION);

    // Missing password -> INVALID_PASSWORD
    const guest = await connectClient(srv.port);
    sockets.push(guest);
    const missingPw = nextMessage(guest);
    guest.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    expect(await missingPw).toMatchObject({ type: 'error', code: 'INVALID_PASSWORD' });

    // Wrong password -> INVALID_PASSWORD
    const wrongPw = nextMessage(guest);
    guest.send(
      JSON.stringify({ type: 'join-room', roomCode: created.roomCode, password: 'errada123' }),
    );
    expect(await wrongPw).toMatchObject({ type: 'error', code: 'INVALID_PASSWORD' });

    // Correct password joins (also broadcasts peer-joined to host)
    const hostSawGuest = nextMessage(host);
    const joinedPromise = nextMessage(guest);
    guest.send(
      JSON.stringify({
        type: 'join-room',
        roomCode: created.roomCode,
        displayName: 'Guest',
        password: 'segredo123',
      }),
    );
    const joined = await joinedPromise;
    expect(joined.type).toBe('room-joined');
    expect((await hostSawGuest).type).toBe('peer-joined');
  });

  it('relays receiver-state only from the receiver about the streamer', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const p1 = await connectClient(srv.port);
    sockets.push(p1);
    const createdPromise = nextMessage(p1);
    p1.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');

    const p2 = await connectClient(srv.port);
    sockets.push(p2);
    const p1SawP2 = nextMessage(p1);
    const p2JoinedPromise = nextMessage(p2);
    p2.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode, displayName: 'Bob' }));
    const [p2Joined] = await Promise.all([p2JoinedPromise, p1SawP2]);
    if (p2Joined.type !== 'room-joined') throw new Error('Expected room-joined');

    const relayPromise = nextMessage(p1);
    p2.send(
      JSON.stringify({
        type: 'receiver-state',
        targetPeerId: created.peerId,
        streamPeerId: created.peerId,
        receiving: false,
      }),
    );
    expect(await relayPromise).toEqual({
      type: 'receiver-state',
      fromPeerId: p2Joined.peerId,
      streamPeerId: created.peerId,
      receiving: false,
    });

    // Spoof: claiming to be a third-party stream peer is rejected
    const spoofPromise = nextMessage(p2);
    p2.send(
      JSON.stringify({
        type: 'receiver-state',
        targetPeerId: created.peerId,
        streamPeerId: p2Joined.peerId,
        receiving: false,
      }),
    );
    expect(await spoofPromise).toMatchObject({ type: 'error', code: 'INVALID_STREAM_PEER' });
  });

  it('rate-limits floods and terminates after repeated violations', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1', {
      rateLimit: { capacity: 3, refillPerSecond: 0, maxViolations: 2 },
    });
    handles.push(srv);

    const client = await connectClient(srv.port);
    sockets.push(client);
    const closed = new Promise<void>((resolve) => client.once('close', () => resolve()));
    const errors: ServerMessage[] = [];
    client.on('message', (data) => {
      const parsed = parseServerMessage(data.toString('utf8'));
      if (parsed?.type === 'error') errors.push(parsed);
    });

    for (let i = 0; i < 8; i++) {
      client.send(JSON.stringify({ type: 'leave-room' }));
    }
    await closed;
    expect(errors.some((e) => e.type === 'error' && e.code === 'RATE_LIMITED')).toBe(true);
  });

  it('rejects room creation beyond maxRooms and serves /healthz', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1', { maxRooms: 1 });
    handles.push(srv);

    const healthRes = await fetch(`http://127.0.0.1:${srv.port}/healthz`);
    expect(healthRes.status).toBe(200);
    const health = (await healthRes.json()) as { status: string; protocolVersion: number };
    expect(health.status).toBe('ok');
    expect(health.protocolVersion).toBe(PROTOCOL_VERSION);

    const healthAlias = await fetch(`http://127.0.0.1:${srv.port}/health?probe=1`);
    expect(healthAlias.status).toBe(200);

    const c1 = await connectClient(srv.port);
    sockets.push(c1);
    const createdPromise = nextMessage(c1);
    c1.send(JSON.stringify({ type: 'create-room' }));
    expect((await createdPromise).type).toBe('room-created');

    const c2 = await connectClient(srv.port);
    sockets.push(c2);
    const fullPromise = nextMessage(c2);
    c2.send(JSON.stringify({ type: 'join-room', roomCode: 'SALA-NOVA-1' }));
    expect(await fullPromise).toMatchObject({ type: 'error', code: 'SERVER_FULL' });
  });

  it('rejects clients speaking a future protocol version', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const client = await connectClient(srv.port);
    sockets.push(client);
    const errPromise = nextMessage(client);
    client.send(JSON.stringify({ type: 'join-room', roomCode: 'SALA1', protocolVersion: 999 }));
    expect(await errPromise).toMatchObject({ type: 'error', code: 'UNSUPPORTED_PROTOCOL' });
  });

  it('keys per-IP connection limits by X-Forwarded-For only when trustProxy is on', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1', {
      maxConnectionsPerIp: 1,
      trustProxy: true,
    });
    handles.push(srv);

    const connectWithForwardedFor = (ip: string): Promise<WebSocket> =>
      new Promise((resolve, reject) => {
        const ws = new WebSocket(`ws://127.0.0.1:${srv.port}`, {
          headers: { 'x-forwarded-for': ip },
        });
        sockets.push(ws);
        ws.once('open', () => resolve(ws));
        ws.once('error', reject);
      });

    await connectWithForwardedFor('203.0.113.1');
    // Same forwarded IP: rejected at handshake (per-IP cap).
    await expect(connectWithForwardedFor('203.0.113.1')).rejects.toThrow();
    // Different forwarded IP: admitted even from the same socket address.
    await expect(connectWithForwardedFor('203.0.113.2')).resolves.toBeInstanceOf(WebSocket);
  });

  it('ignores X-Forwarded-For for connection limits when trustProxy is off', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1', { maxConnectionsPerIp: 1 });
    handles.push(srv);

    const connectWithForwardedFor = (ip: string): Promise<WebSocket> =>
      new Promise((resolve, reject) => {
        const ws = new WebSocket(`ws://127.0.0.1:${srv.port}`, {
          headers: { 'x-forwarded-for': ip },
        });
        sockets.push(ws);
        ws.once('open', () => resolve(ws));
        ws.once('error', reject);
      });

    await connectWithForwardedFor('203.0.113.1');
    await expect(connectWithForwardedFor('203.0.113.2')).rejects.toThrow();
  });

  it('limits room join attempts per IP', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1', { joinAttemptsPerMinute: 1 });
    handles.push(srv);

    const client = await connectClient(srv.port);
    sockets.push(client);
    const firstJoin = nextMessage(client);
    client.send(JSON.stringify({ type: 'join-room', roomCode: 'SALA1' }));
    expect((await firstJoin).type).toBe('room-joined');

    const secondJoin = nextMessage(client);
    client.send(JSON.stringify({ type: 'join-room', roomCode: 'SALA2' }));
    expect(await secondJoin).toMatchObject({ type: 'error', code: 'RATE_LIMITED' });
  });

  it('blocks rejoining a room code ended by explicit leave-room until the TTL expires', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1', { endedRoomTtlMs: 200 });
    handles.push(srv);

    const host = await connectClient(srv.port);
    sockets.push(host);
    const createdPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');

    // Último participante encerra a sala com leave-room explícito.
    host.send(JSON.stringify({ type: 'leave-room' }));

    const rejoiner = await connectClient(srv.port);
    sockets.push(rejoiner);
    const rejectedPromise = nextMessage(rejoiner);
    rejoiner.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    const rejected = await rejectedPromise;
    expect(rejected).toEqual({
      type: 'error',
      code: 'ROOM_ENDED',
      message: 'A sala foi encerrada. Crie ou entre em outra sala.',
    });

    const joined = await waitForRoomJoin(srv.port, created.roomCode, { timeoutMs: 1_500 });
    expect(joined.roomCode).toBe(created.roomCode);
    expect(joined.peers).toEqual([]);
  });

  it('does not block a room code when the last participant leaves by disconnecting', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const host = await connectClient(srv.port);
    sockets.push(host);
    const createdPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') return;
    host.close(); // queda de conexão: não é um encerramento deliberado

    const joined = await waitForRoomJoin(srv.port, created.roomCode, {
      accept: expectRecreatedEmptyRoom,
    });
    expect(joined.type).toBe('room-joined');
  });

  it('does not tombstone a room abandoned by switching to another room', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const host = await connectClient(srv.port);
    sockets.push(host);
    const createdPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') return;

    // Troca de sala via join-room: a antiga morre sem tombstone.
    const switchPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'join-room', roomCode: 'OUTRAS', displayName: 'Alice' }));
    const switched = await switchPromise;
    expect(switched.type).toBe('room-joined');

    const rejoinPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    const rejoined = await rejoinPromise;
    expect(rejoined.type).toBe('room-joined');
  });

  it('rejects joining an ended room without dropping the current one', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    // Alice cria a sala A e a encerra sozinha (leave-room explícito).
    const alice = await connectClient(srv.port);
    sockets.push(alice);
    const createdPromise = nextMessage(alice);
    alice.send(JSON.stringify({ type: 'create-room', displayName: 'Alice' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');
    alice.send(JSON.stringify({ type: 'leave-room' }));

    // Bob entra na sala B (viva) e tenta trocar para a sala A encerrada.
    const bob = await connectClient(srv.port);
    sockets.push(bob);
    const bJoinedPromise = nextMessage(bob);
    bob.send(JSON.stringify({ type: 'join-room', roomCode: 'SALAB', displayName: 'Bob' }));
    const bJoined = await bJoinedPromise;
    expect(bJoined.type).toBe('room-joined');
    if (bJoined.type !== 'room-joined') return;

    const rejectedPromise = nextMessage(bob);
    bob.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    const rejected = await rejectedPromise;
    expect(rejected).toMatchObject({ type: 'error', code: 'ROOM_ENDED' });

    // O join recusado não pode ter derrubado Bob da sala B.
    const carol = await connectClient(srv.port);
    sockets.push(carol);
    const cJoinedPromise = nextMessage(carol);
    carol.send(JSON.stringify({ type: 'join-room', roomCode: 'SALAB', displayName: 'Carol' }));
    const cJoined = await cJoinedPromise;
    expect(cJoined.type).toBe('room-joined');
    if (cJoined.type !== 'room-joined') return;
    expect(cJoined.peers.map((p) => p.peerId)).toContain(bJoined.peerId);
  });
});
