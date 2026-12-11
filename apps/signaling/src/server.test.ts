import { afterEach, describe, expect, it } from 'vitest';
import WebSocket from 'ws';
import { MAX_VIEWERS, parseServerMessage, type ServerMessage } from '@p2p/shared';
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

  it('creates a room, lets a viewer join, and relays offer/answer/ICE', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const host = await connectClient(srv.port);
    sockets.push(host);

    const hostCreatedPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'create-room' }));
    const created = await hostCreatedPromise;
    expect(created.type).toBe('room-created');
    if (created.type !== 'room-created') return;

    const viewer = await connectClient(srv.port);
    sockets.push(viewer);

    const hostPeerJoinedPromise = nextMessage(host);
    const viewerJoinedPromise = nextMessage(viewer);
    viewer.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));

    const viewerJoined = await viewerJoinedPromise;
    const hostPeerJoined = await hostPeerJoinedPromise;

    expect(viewerJoined).toEqual({
      type: 'room-joined',
      roomCode: created.roomCode,
      peerId: expect.any(String),
      broadcasterId: created.peerId,
    });
    if (viewerJoined.type !== 'room-joined') return;

    expect(hostPeerJoined).toEqual({
      type: 'peer-joined',
      peerId: viewerJoined.peerId,
    });

    const viewerOfferPromise = nextMessage(viewer);
    host.send(
      JSON.stringify({
        type: 'offer',
        targetPeerId: viewerJoined.peerId,
        sdp: { type: 'offer', sdp: 'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n' },
      }),
    );
    const relayedOffer = await viewerOfferPromise;
    expect(relayedOffer).toEqual({
      type: 'offer',
      fromPeerId: created.peerId,
      sdp: { type: 'offer', sdp: 'v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\n' },
    });

    const hostAnswerPromise = nextMessage(host);
    viewer.send(
      JSON.stringify({
        type: 'answer',
        targetPeerId: created.peerId,
        sdp: { type: 'answer', sdp: 'v=0\r\no=- 2 2 IN IP4 127.0.0.1\r\n' },
      }),
    );
    const relayedAnswer = await hostAnswerPromise;
    expect(relayedAnswer).toEqual({
      type: 'answer',
      fromPeerId: viewerJoined.peerId,
      sdp: { type: 'answer', sdp: 'v=0\r\no=- 2 2 IN IP4 127.0.0.1\r\n' },
    });
  });

  it('enforces MAX_VIEWERS and notifies viewers when broadcaster leaves', async () => {
    const srv = await createSignalingServer(0, '127.0.0.1');
    handles.push(srv);

    const host = await connectClient(srv.port);
    sockets.push(host);
    const createdPromise = nextMessage(host);
    host.send(JSON.stringify({ type: 'create-room' }));
    const created = await createdPromise;
    if (created.type !== 'room-created') throw new Error('Expected room-created');

    const viewers: WebSocket[] = [];
    for (let i = 0; i < MAX_VIEWERS; i++) {
      const v = await connectClient(srv.port);
      sockets.push(v);
      viewers.push(v);
      const joinedPromise = nextMessage(v);
      v.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
      const joined = await joinedPromise;
      expect(joined.type).toBe('room-joined');
    }

    const extra = await connectClient(srv.port);
    sockets.push(extra);
    const errPromise = nextMessage(extra);
    extra.send(JSON.stringify({ type: 'join-room', roomCode: created.roomCode }));
    const errMsg = await errPromise;
    expect(errMsg).toEqual({
      type: 'error',
      code: 'ROOM_FULL',
      message: expect.any(String),
    });

    const broadcasterLeftPromise = nextMessage(viewers[0]!);
    host.close();
    const leftMsg = await broadcasterLeftPromise;
    expect(leftMsg).toEqual({ type: 'broadcaster-left' });
  });
});
