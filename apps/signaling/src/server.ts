import { randomBytes, randomUUID } from 'node:crypto';
import { WebSocketServer, WebSocket } from 'ws';
import {
  MAX_PARTICIPANTS,
  ROOM_CODE_LENGTH,
  parseClientMessage,
  sanitizeDisplayName,
  type PeerInfo,
  type ServerMessage,
} from '@p2p/shared';

interface Peer {
  id: string;
  ws: WebSocket;
  roomCode: string | null;
  displayName: string;
  isStreaming: boolean;
  isAlive: boolean;
}

interface Room {
  code: string;
  participants: Set<string>;
  nextParticipantNumber: number;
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

function toPeerInfo(peer: Peer): PeerInfo {
  return {
    peerId: peer.id,
    displayName: peer.displayName,
    isStreaming: peer.isStreaming,
  };
}

function resolveDisplayName(rawName: string | undefined, room: Room): string {
  const sanitized = sanitizeDisplayName(rawName);
  const participantNumber = room.nextParticipantNumber++;
  return sanitized || `Participante ${participantNumber}`;
}

export const DEFAULT_HEARTBEAT_INTERVAL_MS = 25_000;

export interface SignalingServerOptions {
  heartbeatIntervalMs?: number;
}

export interface SignalingServerHandle {
  wss: WebSocketServer;
  port: number;
  close: () => Promise<void>;
}

/**
 * Creates and starts the WebSocket signaling server.
 * Handles symmetric multi-participant rooms, stream state announcements,
 * and relays WebRTC offers, answers, and ICE candidates keyed by streamPeerId.
 */
export async function createSignalingServer(
  port = 8787,
  host = '0.0.0.0',
  options: SignalingServerOptions = {},
): Promise<SignalingServerHandle> {
  const wss = new WebSocketServer({ port, host });
  const peers = new Map<string, Peer>();
  const rooms = new Map<string, Room>();
  const heartbeatIntervalMs = options.heartbeatIntervalMs ?? DEFAULT_HEARTBEAT_INTERVAL_MS;

  const heartbeatTimer =
    heartbeatIntervalMs > 0
      ? setInterval(() => {
          for (const peer of peers.values()) {
            if (peer.ws.readyState !== WebSocket.OPEN) continue;
            if (!peer.isAlive) {
              peer.ws.terminate();
              continue;
            }
            peer.isAlive = false;
            peer.ws.ping();
          }
        }, heartbeatIntervalMs)
      : null;
  heartbeatTimer?.unref();

  function broadcastToRoom(room: Room, excludePeerId: string, msg: ServerMessage): void {
    for (const participantId of room.participants) {
      if (participantId === excludePeerId) continue;
      const participant = peers.get(participantId);
      if (participant) {
        send(participant.ws, msg);
      }
    }
  }

  function leaveCurrentRoom(peer: Peer): void {
    if (!peer.roomCode) return;
    const room = rooms.get(peer.roomCode);
    const oldRoomCode = peer.roomCode;
    peer.roomCode = null;
    peer.isStreaming = false;

    if (!room) return;

    room.participants.delete(peer.id);
    if (room.participants.size === 0) {
      rooms.delete(oldRoomCode);
      return;
    }

    broadcastToRoom(room, peer.id, { type: 'peer-left', peerId: peer.id });
  }

  wss.on('connection', (ws) => {
    const peer: Peer = {
      id: randomUUID(),
      ws,
      roomCode: null,
      displayName: '',
      isStreaming: false,
      isAlive: true,
    };
    peers.set(peer.id, peer);

    ws.on('pong', () => {
      peer.isAlive = true;
    });

    ws.on('message', (data) => {
      peer.isAlive = true;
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
          const room: Room = {
            code: roomCode,
            participants: new Set([peer.id]),
            nextParticipantNumber: 1,
          };
          rooms.set(roomCode, room);
          peer.roomCode = roomCode;
          peer.isStreaming = false;
          peer.displayName = resolveDisplayName(msg.displayName, room);
          send(ws, {
            type: 'room-created',
            roomCode,
            peerId: peer.id,
            displayName: peer.displayName,
          });
          break;
        }

        case 'join-room': {
          let room = rooms.get(msg.roomCode);
          if (room) {
            if (peer.roomCode === room.code) {
              send(ws, {
                type: 'error',
                code: 'ALREADY_IN_ROOM',
                message: 'Você já está nesta sala.',
              });
              return;
            }
            if (room.participants.size >= MAX_PARTICIPANTS) {
              send(ws, {
                type: 'error',
                code: 'ROOM_FULL',
                message: `Sala cheia (máximo ${MAX_PARTICIPANTS} participantes).`,
              });
              return;
            }
          }
          leaveCurrentRoom(peer);

          if (!room) {
            room = {
              code: msg.roomCode,
              participants: new Set(),
              nextParticipantNumber: 1,
            };
            rooms.set(room.code, room);
          }

          const existingPeers: PeerInfo[] = [];
          for (const participantId of room.participants) {
            const participant = peers.get(participantId);
            if (participant) {
              existingPeers.push(toPeerInfo(participant));
            }
          }

          room.participants.add(peer.id);
          peer.roomCode = room.code;
          peer.isStreaming = false;
          peer.displayName = resolveDisplayName(msg.displayName, room);

          send(ws, {
            type: 'room-joined',
            roomCode: room.code,
            peerId: peer.id,
            displayName: peer.displayName,
            peers: existingPeers,
          });

          broadcastToRoom(room, peer.id, {
            type: 'peer-joined',
            peer: toPeerInfo(peer),
          });
          break;
        }

        case 'stream-state': {
          if (!peer.roomCode) {
            send(ws, { type: 'error', code: 'NOT_IN_ROOM', message: 'Entre em uma sala primeiro.' });
            return;
          }
          const room = rooms.get(peer.roomCode);
          if (!room) return;
          peer.isStreaming = msg.isStreaming;
          broadcastToRoom(room, peer.id, {
            type: 'peer-stream-state',
            peerId: peer.id,
            isStreaming: peer.isStreaming,
          });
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
          if (!target || target.roomCode !== peer.roomCode || target.id === peer.id) {
            send(ws, {
              type: 'error',
              code: 'TARGET_NOT_FOUND',
              message: 'Participante não encontrado na sala.',
            });
            return;
          }

          const validStreamPeer =
            msg.type === 'offer'
              ? msg.streamPeerId === peer.id
              : msg.type === 'answer'
                ? msg.streamPeerId === target.id
                : msg.streamPeerId === peer.id || msg.streamPeerId === target.id;

          if (!validStreamPeer) {
            send(ws, {
              type: 'error',
              code: 'INVALID_STREAM_PEER',
              message: 'Identificador de transmissão inválido.',
            });
            return;
          }

          if (msg.type === 'offer') {
            send(target.ws, {
              type: 'offer',
              fromPeerId: peer.id,
              streamPeerId: msg.streamPeerId,
              sdp: msg.sdp,
            });
          } else if (msg.type === 'answer') {
            send(target.ws, {
              type: 'answer',
              fromPeerId: peer.id,
              streamPeerId: msg.streamPeerId,
              sdp: msg.sdp,
            });
          } else {
            send(target.ws, {
              type: 'ice-candidate',
              fromPeerId: peer.id,
              streamPeerId: msg.streamPeerId,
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
        if (heartbeatTimer) {
          clearInterval(heartbeatTimer);
        }
        for (const client of wss.clients) {
          client.terminate();
        }
        wss.close((err) => (err ? reject(err) : resolve()));
      }),
  };
}
