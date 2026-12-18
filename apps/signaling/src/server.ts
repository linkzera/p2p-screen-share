import { createHash, randomBytes, randomUUID, timingSafeEqual } from 'node:crypto';
import { createServer, type IncomingMessage, type Server as HttpServer } from 'node:http';
import { WebSocketServer, WebSocket } from 'ws';
import {
  MAX_PARTICIPANTS,
  PROTOCOL_VERSION,
  ROOM_CODE_LENGTH,
  isSupportedProtocolVersion,
  parseClientMessage,
  sanitizeDisplayName,
  type PeerInfo,
  type ServerMessage,
} from '@p2p/shared';
import { getIceServersForClients } from './ice-servers.js';

interface Peer {
  id: string;
  ws: WebSocket;
  ip: string;
  roomCode: string | null;
  displayName: string;
  isStreaming: boolean;
  isAlive: boolean;
  rateTokens: number;
  rateLastRefillAt: number;
  rateViolations: number;
}

interface Room {
  code: string;
  participants: Set<string>;
  nextParticipantNumber: number;
  passwordHash?: string;
}

const ROOM_ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';

export const DEFAULT_MAX_PAYLOAD_BYTES = 256 * 1024;
export const DEFAULT_MAX_ROOMS = 1_000;
export const DEFAULT_MAX_PEERS = 2_000;
export const DEFAULT_MAX_CONNECTIONS_PER_IP = 32;
export const DEFAULT_RATE_CAPACITY = 240;
export const DEFAULT_RATE_REFILL_PER_SECOND = 120;
export const DEFAULT_MAX_RATE_VIOLATIONS = 10;
export const DEFAULT_JOIN_ATTEMPTS_PER_MINUTE = 60;
export const DEFAULT_ICE_SERVERS_FETCHES_PER_MINUTE = 120;
/**
 * TTL do "tombstone" de sala encerrada: quando o último participante sai com
 * `leave-room` explícito, o código fica bloqueado por este período para que
 * clientes reconectando em segundo plano não ressuscitem a sala sozinhos.
 */
export const DEFAULT_ENDED_ROOM_TTL_MS = 10 * 60_000;
const JOIN_WINDOW_MS = 60_000;
const MAX_ENDED_ROOMS = 10_000;

function generateRoomCode(existing: Map<string, Room>, isEnded: (code: string) => boolean): string {
  for (let attempt = 0; attempt < 20; attempt++) {
    const bytes = randomBytes(ROOM_CODE_LENGTH);
    let code = '';
    for (let i = 0; i < ROOM_CODE_LENGTH; i++) {
      code += ROOM_ALPHABET[bytes[i]! % ROOM_ALPHABET.length];
    }
    if (!existing.has(code) && !isEnded(code)) {
      return code;
    }
  }
  throw new Error('Failed to generate unique room code');
}

function hashRoomPassword(password: string): string {
  return createHash('sha256').update(password, 'utf8').digest('hex');
}

function passwordMatches(room: Room, password: string | undefined): boolean {
  if (!room.passwordHash) return true;
  if (!password) return false;
  const expected = Buffer.from(room.passwordHash, 'hex');
  const actual = Buffer.from(hashRoomPassword(password), 'hex');
  return expected.length === actual.length && timingSafeEqual(expected, actual);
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
  // Only unnamed participants consume a number, so "Participante N" stays sequential.
  return sanitized || `Participante ${room.nextParticipantNumber++}`;
}

export const DEFAULT_HEARTBEAT_INTERVAL_MS = 10_000;

export interface RateLimitOptions {
  capacity?: number;
  refillPerSecond?: number;
  maxViolations?: number;
}

export interface SignalingServerOptions {
  heartbeatIntervalMs?: number;
  maxPayloadBytes?: number;
  maxRooms?: number;
  maxPeers?: number;
  maxConnectionsPerIp?: number;
  joinAttemptsPerMinute?: number;
  iceServersFetchesPerMinute?: number;
  rateLimit?: RateLimitOptions;
  /** Trust X-Forwarded-For (only behind a trusted reverse proxy, e.g. TRUST_PROXY=1). */
  trustProxy?: boolean;
  /** How long a room code stays blocked after its last member leaves via explicit leave-room. */
  endedRoomTtlMs?: number;
}

export interface SignalingServerHandle {
  wss: WebSocketServer;
  httpServer: HttpServer;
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
  const peers = new Map<string, Peer>();
  const rooms = new Map<string, Room>();
  const endedRooms = new Map<string, number>();
  const connectionsByIp = new Map<string, number>();
  const joinAttemptsByIp = new Map<string, number[]>();
  const iceServersFetchesByIp = new Map<string, number[]>();
  const heartbeatIntervalMs = options.heartbeatIntervalMs ?? DEFAULT_HEARTBEAT_INTERVAL_MS;
  const maxRooms = options.maxRooms ?? DEFAULT_MAX_ROOMS;
  const maxPeers = options.maxPeers ?? DEFAULT_MAX_PEERS;
  const maxConnectionsPerIp = options.maxConnectionsPerIp ?? DEFAULT_MAX_CONNECTIONS_PER_IP;
  const joinAttemptsPerMinute = options.joinAttemptsPerMinute ?? DEFAULT_JOIN_ATTEMPTS_PER_MINUTE;
  const rateCapacity = options.rateLimit?.capacity ?? DEFAULT_RATE_CAPACITY;
  const rateRefillPerSecond = options.rateLimit?.refillPerSecond ?? DEFAULT_RATE_REFILL_PER_SECOND;
  const maxRateViolations = options.rateLimit?.maxViolations ?? DEFAULT_MAX_RATE_VIOLATIONS;
  const trustProxy = options.trustProxy ?? false;
  const endedRoomTtlMs = options.endedRoomTtlMs ?? DEFAULT_ENDED_ROOM_TTL_MS;

  function getClientIp(req: IncomingMessage): string {
    if (trustProxy) {
      const forwarded = req.headers['x-forwarded-for'];
      const first = Array.isArray(forwarded) ? forwarded[0] : forwarded;
      const ip = first?.split(',')[0]?.trim();
      if (ip && ip.length <= 64) return ip;
    }
    return req.socket.remoteAddress ?? 'unknown';
  }

  const httpServer = createServer((req, res) => {
    const url = req.url ?? '/';
    let pathname = '/';
    try {
      pathname = new URL(url, 'http://localhost').pathname;
    } catch {
      // Invalid request targets fall through to the normal 404 response.
    }
    if (pathname === '/healthz' || pathname === '/health') {
      const body = JSON.stringify({
        status: 'ok',
        rooms: rooms.size,
        peers: peers.size,
        protocolVersion: PROTOCOL_VERSION,
      });
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(body);
      return;
    }
    if (pathname === '/api/ice-servers' && req.method === 'GET') {
      const ip = getClientIp(req);
      // Viewer web em outra origem (Cloudflare Pages) busca credenciais TURN
      // curtas aqui; o endpoint é público por design.
      const corsHeaders = { 'access-control-allow-origin': '*' };
      if (!recordIceServersFetch(ip)) {
        res.writeHead(429, {
          ...corsHeaders,
          'cache-control': 'private, no-store',
          'content-type': 'text/plain; charset=utf-8',
        });
        res.end('Too Many Requests');
        return;
      }
      void getIceServersForClients()
        .then((iceServers) => {
          res.writeHead(200, {
            ...corsHeaders,
            'content-type': 'application/json',
            'cache-control': 'private, no-store',
          });
          res.end(JSON.stringify(iceServers));
        })
        .catch(() => {
          res.writeHead(503, {
            ...corsHeaders,
            'cache-control': 'private, no-store',
            'content-type': 'application/json',
          });
          res.end(JSON.stringify({ error: 'ice_servers_unavailable' }));
        });
      return;
    }
    if (pathname === '/' && (req.method === 'GET' || req.method === 'HEAD')) {
      res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' });
      res.end('Salinha P2P signaling server. Use uma conexão WebSocket.');
      return;
    }
    res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('Not found');
  });

  const wss = new WebSocketServer({
    server: httpServer,
    maxPayload: options.maxPayloadBytes ?? DEFAULT_MAX_PAYLOAD_BYTES,
    verifyClient: (info, cb) => {
      const ip = getClientIp(info.req);
      if (peers.size >= maxPeers || (connectionsByIp.get(ip) ?? 0) >= maxConnectionsPerIp) {
        cb(false, 429, 'Too Many Connections');
        return;
      }
      cb(true);
    },
  });

  wss.on('error', (err) => {
    console.error('[signaling] websocket server error:', err.message);
  });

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
    const payload = JSON.stringify(msg);
    for (const participantId of room.participants) {
      if (participantId === excludePeerId) continue;
      const participant = peers.get(participantId);
      if (participant && participant.ws.readyState === WebSocket.OPEN) {
        participant.ws.send(payload);
      }
    }
  }

  function pruneEndedRooms(now = Date.now()): void {
    for (const [code, expiresAt] of endedRooms) {
      if (expiresAt <= now) endedRooms.delete(code);
    }
  }

  function isRoomEnded(code: string): boolean {
    const expiresAt = endedRooms.get(code);
    if (expiresAt === undefined) return false;
    if (expiresAt <= Date.now()) {
      endedRooms.delete(code);
      return false;
    }
    return true;
  }

  function leaveCurrentRoom(peer: Peer, markEnded = false): void {
    if (!peer.roomCode) return;
    const room = rooms.get(peer.roomCode);
    const oldRoomCode = peer.roomCode;
    peer.roomCode = null;
    peer.isStreaming = false;

    if (!room) return;

    room.participants.delete(peer.id);
    if (room.participants.size === 0) {
      rooms.delete(oldRoomCode);
      if (markEnded) {
        // Encerramento deliberado ("Sair da sala"): bloqueia o código por um
        // TTL para que reconectores automáticos não recriem a sala sozinhos.
        pruneEndedRooms();
        if (endedRooms.size >= MAX_ENDED_ROOMS) {
          const oldestKey = endedRooms.keys().next().value;
          if (oldestKey !== undefined) endedRooms.delete(oldestKey);
        }
        endedRooms.set(oldRoomCode, Date.now() + endedRoomTtlMs);
      }
      return;
    }

    broadcastToRoom(room, peer.id, { type: 'peer-left', peerId: peer.id });
  }

  /** Token bucket: returns false (and counts a violation) when the budget is exhausted. */
  function consumeRateToken(peer: Peer): boolean {
    const now = Date.now();
    const elapsedMs = Math.max(0, now - peer.rateLastRefillAt);
    peer.rateLastRefillAt = now;
    peer.rateTokens = Math.min(
      rateCapacity,
      peer.rateTokens + (elapsedMs / 1000) * rateRefillPerSecond,
    );
    if (peer.rateTokens < 1) {
      peer.rateViolations += 1;
      return false;
    }
    peer.rateTokens -= 1;
    return true;
  }

  const iceServersFetchesPerMinute =
    options.iceServersFetchesPerMinute ?? DEFAULT_ICE_SERVERS_FETCHES_PER_MINUTE;

  function recordIceServersFetch(ip: string): boolean {
    const now = Date.now();
    const recent = (iceServersFetchesByIp.get(ip) ?? []).filter((t) => now - t < JOIN_WINDOW_MS);
    if (recent.length >= iceServersFetchesPerMinute) {
      iceServersFetchesByIp.set(ip, recent);
      return false;
    }
    recent.push(now);
    iceServersFetchesByIp.set(ip, recent);
    if (iceServersFetchesByIp.size > 10_000) {
      const cutoff = now - JOIN_WINDOW_MS;
      for (const [key, stamps] of iceServersFetchesByIp) {
        if (stamps.every((t) => t < cutoff)) {
          iceServersFetchesByIp.delete(key);
        }
      }
    }
    return true;
  }

  function recordJoinAttempt(ip: string): boolean {
    const now = Date.now();
    const recent = (joinAttemptsByIp.get(ip) ?? []).filter((t) => now - t < JOIN_WINDOW_MS);
    if (recent.length >= joinAttemptsPerMinute) {
      joinAttemptsByIp.set(ip, recent);
      return false;
    }
    recent.push(now);
    joinAttemptsByIp.set(ip, recent);
    // Bound memory under IP rotation: evict fully-expired entries when the map grows large.
    if (joinAttemptsByIp.size > 10_000) {
      const cutoff = now - JOIN_WINDOW_MS;
      for (const [key, stamps] of joinAttemptsByIp) {
        if (stamps.every((t) => t < cutoff)) {
          joinAttemptsByIp.delete(key);
        }
      }
    }
    return true;
  }

  wss.on('connection', (ws, req) => {
    const ip = getClientIp(req);
    connectionsByIp.set(ip, (connectionsByIp.get(ip) ?? 0) + 1);
    const peer: Peer = {
      id: randomUUID(),
      ws,
      ip,
      roomCode: null,
      displayName: '',
      isStreaming: false,
      isAlive: true,
      rateTokens: rateCapacity,
      rateLastRefillAt: Date.now(),
      rateViolations: 0,
    };
    peers.set(peer.id, peer);

    ws.on('error', (err) => {
      console.error('[signaling] socket error:', err.message);
      try {
        ws.terminate();
      } catch {
        // Socket already gone.
      }
    });

    ws.on('pong', () => {
      peer.isAlive = true;
    });

    ws.on('message', (data) => {
      peer.isAlive = true;
      try {
        if (!consumeRateToken(peer)) {
          send(ws, {
            type: 'error',
            code: 'RATE_LIMITED',
            message: 'Muitas mensagens em pouco tempo. Aguarde um instante.',
          });
          if (peer.rateViolations >= maxRateViolations) {
            ws.terminate();
          }
          return;
        }

        const raw = typeof data === 'string' ? data : data.toString('utf8');
        const msg = parseClientMessage(raw);
        if (!msg) {
          send(ws, {
            type: 'error',
            code: 'INVALID_MESSAGE',
            message: 'Invalid signaling message',
          });
          return;
        }

        switch (msg.type) {
          case 'create-room': {
            if (!isSupportedProtocolVersion(msg.protocolVersion)) {
              send(ws, {
                type: 'error',
                code: 'UNSUPPORTED_PROTOCOL',
                message: 'Cliente mais novo que o servidor. Atualize o servidor de sinalização.',
              });
              return;
            }
            if (!recordJoinAttempt(peer.ip)) {
              send(ws, {
                type: 'error',
                code: 'RATE_LIMITED',
                message: 'Muitas tentativas de sala. Aguarde um minuto.',
              });
              return;
            }
            if (rooms.size >= maxRooms) {
              send(ws, {
                type: 'error',
                code: 'SERVER_FULL',
                message: 'Servidor cheio no momento. Tente novamente mais tarde.',
              });
              return;
            }
            leaveCurrentRoom(peer);
            const roomCode = generateRoomCode(rooms, isRoomEnded);
            const room: Room = {
              code: roomCode,
              participants: new Set([peer.id]),
              nextParticipantNumber: 1,
              ...(msg.password ? { passwordHash: hashRoomPassword(msg.password) } : {}),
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
              protocolVersion: PROTOCOL_VERSION,
            });
            break;
          }

          case 'join-room': {
            if (!isSupportedProtocolVersion(msg.protocolVersion)) {
              send(ws, {
                type: 'error',
                code: 'UNSUPPORTED_PROTOCOL',
                message: 'Cliente mais novo que o servidor. Atualize o servidor de sinalização.',
              });
              return;
            }
            if (!recordJoinAttempt(peer.ip)) {
              send(ws, {
                type: 'error',
                code: 'RATE_LIMITED',
                message: 'Muitas tentativas de sala. Aguarde um minuto.',
              });
              return;
            }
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
              if (!passwordMatches(room, msg.password)) {
                send(ws, {
                  type: 'error',
                  code: 'INVALID_PASSWORD',
                  message: 'Senha da sala inválida ou ausente.',
                });
                return;
              }
            }
            if (!room && isRoomEnded(msg.roomCode)) {
              send(ws, {
                type: 'error',
                code: 'ROOM_ENDED',
                message: 'A sala foi encerrada. Crie ou entre em outra sala.',
              });
              return;
            }
            if (!room && rooms.size >= maxRooms) {
              send(ws, {
                type: 'error',
                code: 'SERVER_FULL',
                message: 'Servidor cheio no momento. Tente novamente mais tarde.',
              });
              return;
            }
            leaveCurrentRoom(peer);

            if (!room) {
              room = {
                code: msg.roomCode,
                participants: new Set(),
                nextParticipantNumber: 1,
                ...(msg.password ? { passwordHash: hashRoomPassword(msg.password) } : {}),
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
              protocolVersion: PROTOCOL_VERSION,
            });

            broadcastToRoom(room, peer.id, {
              type: 'peer-joined',
              peer: toPeerInfo(peer),
            });
            break;
          }

          case 'stream-state': {
            if (!peer.roomCode) {
              send(ws, {
                type: 'error',
                code: 'NOT_IN_ROOM',
                message: 'Entre em uma sala primeiro.',
              });
              return;
            }
            const room = rooms.get(peer.roomCode);
            if (!room) return;
            if (peer.isStreaming === msg.isStreaming) break;
            peer.isStreaming = msg.isStreaming;
            broadcastToRoom(room, peer.id, {
              type: 'peer-stream-state',
              peerId: peer.id,
              isStreaming: peer.isStreaming,
            });
            break;
          }

          case 'receiver-state': {
            if (!peer.roomCode) {
              send(ws, {
                type: 'error',
                code: 'NOT_IN_ROOM',
                message: 'Entre em uma sala primeiro.',
              });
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
            if (msg.streamPeerId !== target.id) {
              send(ws, {
                type: 'error',
                code: 'INVALID_STREAM_PEER',
                message: 'Identificador de transmissão inválido.',
              });
              return;
            }
            send(target.ws, {
              type: 'receiver-state',
              fromPeerId: peer.id,
              streamPeerId: msg.streamPeerId,
              receiving: msg.receiving,
            });
            break;
          }

          case 'offer':
          case 'answer':
          case 'ice-candidate': {
            if (!peer.roomCode) {
              send(ws, {
                type: 'error',
                code: 'NOT_IN_ROOM',
                message: 'Entre em uma sala primeiro.',
              });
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
            leaveCurrentRoom(peer, true);
            break;
          }
        }
      } catch (err) {
        console.error(
          '[signaling] failed to handle message:',
          err instanceof Error ? err.message : err,
        );
        send(ws, {
          type: 'error',
          code: 'INTERNAL_ERROR',
          message: 'Erro interno ao processar a mensagem.',
        });
      }
    });

    ws.on('close', () => {
      leaveCurrentRoom(peer);
      peers.delete(peer.id);
      const remaining = (connectionsByIp.get(ip) ?? 1) - 1;
      if (remaining <= 0) {
        connectionsByIp.delete(ip);
      } else {
        connectionsByIp.set(ip, remaining);
      }
    });
  });

  httpServer.listen(port, host);

  await new Promise<void>((resolve, reject) => {
    httpServer.once('listening', () => resolve());
    httpServer.once('error', (err) => reject(err));
  });

  const addr = httpServer.address();
  const actualPort = typeof addr === 'object' && addr ? addr.port : port;

  let closed = false;
  return {
    wss,
    httpServer,
    port: actualPort,
    close: async () => {
      if (closed) return;
      closed = true;
      if (heartbeatTimer) {
        clearInterval(heartbeatTimer);
      }
      for (const client of wss.clients) {
        client.terminate();
      }
      await Promise.allSettled([
        new Promise<void>((resolve, reject) => {
          wss.close((err) => (err ? reject(err) : resolve()));
        }),
        new Promise<void>((resolve, reject) => {
          httpServer.close((err) => (err ? reject(err) : resolve()));
        }),
      ]);
      peers.clear();
      rooms.clear();
      endedRooms.clear();
      connectionsByIp.clear();
      joinAttemptsByIp.clear();
      iceServersFetchesByIp.clear();
    },
  };
}
