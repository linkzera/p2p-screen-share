import { randomBytes, randomUUID } from 'node:crypto';
import { WebSocketServer, WebSocket } from 'ws';
import {
  MAX_VIEWERS,
  ROOM_CODE_LENGTH,
  parseClientMessage,
  type ServerMessage,
} from '@p2p/shared';

interface Peer {
  id: string;
  ws: WebSocket;
  roomCode: string | null;
  role: 'broadcaster' | 'viewer' | null;
}

interface Room {
  code: string;
  broadcasterId: string;
  viewers: Set<string>;
}

const ROOM_ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';

function generateRoomCode(existing: Map<string, Room>): string {
  for (let attempt = 0; attempt < 20; attempt++) {
    const bytes = randomBytes(ROOM_CODE_LENGTH);
    let code = '';
    for (let i = 0; i < ROOM_CODE_LENGTH; i++) {
      code += ROOM_ALPHABET[bytes[i]! % ROOM_ALPHABET.length];
    }
    if (!existing.has(code)) {
      return code;
    }
  }
  throw new Error('Failed to generate unique room code');
}

function send(ws: WebSocket, msg: ServerMessage): void {
  if (ws.readyState === WebSocket.OPEN) {
    ws.send(JSON.stringify(msg));
  }
}

export interface SignalingServerHandle {
  wss: WebSocketServer;
  port: number;
  close: () => Promise<void>;
}

/**
 * Creates and starts the WebSocket signaling server.
 * Handles room creation/joining and relays WebRTC offers, answers, and ICE candidates.
 */
export async function createSignalingServer(
  port = 8787,
  host = '0.0.0.0',
): Promise<SignalingServerHandle> {
  const wss = new WebSocketServer({ port, host });
  const peers = new Map<string, Peer>();
  const rooms = new Map<string, Room>();

  function leaveCurrentRoom(peer: Peer): void {
    if (!peer.roomCode) return;
    const room = rooms.get(peer.roomCode);
    const oldRoomCode = peer.roomCode;
    const oldRole = peer.role;
    peer.roomCode = null;
    peer.role = null;

    if (!room) return;

    if (oldRole === 'broadcaster' && room.broadcasterId === peer.id) {
      for (const viewerId of room.viewers) {
        const viewer = peers.get(viewerId);
        if (viewer) {
          viewer.roomCode = null;
          viewer.role = null;
          send(viewer.ws, { type: 'broadcaster-left' });
        }
      }
      rooms.delete(oldRoomCode);
      return;
    }

    if (oldRole === 'viewer') {
      room.viewers.delete(peer.id);
      const broadcaster = peers.get(room.broadcasterId);
      if (broadcaster) {
        send(broadcaster.ws, { type: 'peer-left', peerId: peer.id });
      }
    }
  }

  wss.on('connection', (ws) => {
    const peer: Peer = {
      id: randomUUID(),
      ws,
      roomCode: null,
      role: null,
    };
    peers.set(peer.id, peer);

    ws.on('message', (data) => {
      const raw = typeof data === 'string' ? data : data.toString('utf8');
      const msg = parseClientMessage(raw);
      if (!msg) {
        send(ws, { type: 'error', code: 'INVALID_MESSAGE', message: 'Invalid signaling message' });
        return;
      }

      switch (msg.type) {
        case 'create-room': {
          leaveCurrentRoom(peer);
          const roomCode = generateRoomCode(rooms);
          rooms.set(roomCode, {
            code: roomCode,
            broadcasterId: peer.id,
            viewers: new Set(),
          });
          peer.roomCode = roomCode;
          peer.role = 'broadcaster';
          send(ws, { type: 'room-created', roomCode, peerId: peer.id });
          break;
        }

        case 'join-room': {
          const room = rooms.get(msg.roomCode);
          if (!room) {
            send(ws, { type: 'error', code: 'ROOM_NOT_FOUND', message: 'Sala não encontrada.' });
            return;
          }
          if (room.viewers.size >= MAX_VIEWERS) {
            send(ws, {
              type: 'error',
              code: 'ROOM_FULL',
              message: `Sala cheia (máximo ${MAX_VIEWERS} espectadores).`,
            });
            return;
          }
          leaveCurrentRoom(peer);
          room.viewers.add(peer.id);
          peer.roomCode = room.code;
          peer.role = 'viewer';

          send(ws, {
            type: 'room-joined',
            roomCode: room.code,
            peerId: peer.id,
            broadcasterId: room.broadcasterId,
          });

          const broadcaster = peers.get(room.broadcasterId);
          if (broadcaster) {
            send(broadcaster.ws, { type: 'peer-joined', peerId: peer.id });
          }
          break;
        }

        case 'offer':
        case 'answer':
        case 'ice-candidate': {
          if (!peer.roomCode) {
            send(ws, { type: 'error', code: 'NOT_IN_ROOM', message: 'Entre em uma sala primeiro.' });
            return;
          }
          const target = peers.get(msg.targetPeerId);
          if (!target || target.roomCode !== peer.roomCode) {
            send(ws, {
              type: 'error',
              code: 'TARGET_NOT_FOUND',
              message: 'Participante não encontrado na sala.',
            });
            return;
          }
          if (msg.type === 'offer') {
            send(target.ws, { type: 'offer', fromPeerId: peer.id, sdp: msg.sdp });
          } else if (msg.type === 'answer') {
            send(target.ws, { type: 'answer', fromPeerId: peer.id, sdp: msg.sdp });
          } else {
            send(target.ws, {
              type: 'ice-candidate',
              fromPeerId: peer.id,
              candidate: msg.candidate,
            });
          }
          break;
        }

        case 'leave-room': {
          leaveCurrentRoom(peer);
          break;
        }
      }
    });

    ws.on('close', () => {
      leaveCurrentRoom(peer);
      peers.delete(peer.id);
    });
  });

  await new Promise<void>((resolve, reject) => {
    wss.once('listening', () => resolve());
    wss.once('error', (err) => reject(err));
  });

  const addr = wss.address();
  const actualPort = typeof addr === 'object' && addr ? addr.port : port;

  return {
    wss,
    port: actualPort,
    close: () =>
      new Promise<void>((resolve, reject) => {
        for (const client of wss.clients) {
          client.terminate();
        }
        wss.close((err) => (err ? reject(err) : resolve()));
      }),
  };
}
