// Sinalização do Salinha em Cloudflare Worker + Durable Object.
//
// Mesmo protocolo e mesmos limites dos servidores Rust/TypeScript
// (packages/shared), com estado em DO único: salas/tombstones persistidos em
// storage e participantes reconstruídos dos attachments dos WebSockets
// hibernáveis — o objeto pode dormir entre mensagens sem perder a sala.
import {
  MAX_PARTICIPANTS,
  PROTOCOL_VERSION,
  ROOM_CODE_LENGTH,
  isSupportedProtocolVersion,
  parseClientMessage,
  sanitizeDisplayName,
} from '@p2p/shared';

const MAX_ROOMS = 1_000;
const MAX_PEERS = 2_000;
const MAX_CONNECTIONS_PER_IP = 32;
const RATE_CAPACITY = 240;
const RATE_REFILL_PER_SECOND = 120;
const MAX_RATE_VIOLATIONS = 10;
const JOIN_ATTEMPTS_PER_MINUTE = 60;
const JOIN_WINDOW_MS = 60_000;
const ENDED_ROOM_TTL_MS = 10 * 60_000;
const MAX_ENDED_ROOMS = 10_000;
const HEARTBEAT_ALARM_MS = 30_000;

const ROOM_ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';

function generateRoomCode(existing, isEnded) {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const bytes = crypto.getRandomValues(new Uint8Array(ROOM_CODE_LENGTH));
    let code = '';
    for (const byte of bytes) code += ROOM_ALPHABET[byte % ROOM_ALPHABET.length];
    if (!existing.has(code) && !isEnded(code)) return code;
  }
  throw new Error('Failed to generate unique room code');
}

async function hashRoomPassword(password) {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(password));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

function passwordMatches(a, b) {
  if (!a) return true;
  if (!b || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i += 1) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

export class SignalingDO {
  constructor(state, env) {
    this.state = state;
    this.env = env;
    this.rooms = new Map(); // code -> { passwordHash?, nextParticipantNumber }
    this.ended = new Map(); // code -> expiresAt (ms)
    this.joinAttempts = new Map(); // ip -> number[] (memória; ok resetar ao dormir)
    state.blockConcurrencyWhile(async () => {
      for (const [key, value] of await state.storage.list({ prefix: 'room:' })) {
        this.rooms.set(key.slice('room:'.length), value);
      }
      for (const [key, value] of await state.storage.list({ prefix: 'ended:' })) {
        this.ended.set(key.slice('ended:'.length), value);
      }
    });
  }

  collectPeers() {
    const peers = new Map();
    for (const ws of this.state.getWebSockets()) {
      const attachment = ws.deserializeAttachment();
      if (attachment?.peerId) peers.set(attachment.peerId, { ws, ...attachment });
    }
    return peers;
  }

  updatePeer(ws, patch) {
    const current = ws.deserializeAttachment() ?? {};
    const next = { ...current, ...patch, lastSeen: Date.now() };
    ws.serializeAttachment(next);
    return next;
  }

  sendJson(ws, message) {
    try {
      ws.send(JSON.stringify(message));
    } catch {
      // Socket já encerrado; o cleanup roda no webSocketClose/alarm.
    }
  }

  roomPeers(peers, roomCode) {
    return [...peers.values()].filter((peer) => peer.roomCode === roomCode);
  }

  async persistRoom(code) {
    const room = this.rooms.get(code);
    if (room) await this.state.storage.put(`room:${code}`, room);
  }

  async scheduleAlarm() {
    const current = await this.state.storage.getAlarm();
    if (!current) await this.state.storage.setAlarm(Date.now() + HEARTBEAT_ALARM_MS);
  }

  async fetch(request) {
    const url = new URL(request.url);

    if (url.pathname === '/healthz' || url.pathname === '/health') {
      return Response.json(
        {
          status: 'ok',
          rooms: this.rooms.size,
          peers: this.state.getWebSockets().length,
          protocolVersion: PROTOCOL_VERSION,
        },
        { headers: { 'cache-control': 'no-store' } },
      );
    }

    const upgrade = request.headers.get('Upgrade');
    if (!upgrade || upgrade.toLowerCase() !== 'websocket') {
      if (url.pathname === '/' && request.method === 'GET') {
        return new Response('Salinha P2P signaling server. Use uma conexão WebSocket.', {
          headers: { 'content-type': 'text/plain; charset=utf-8' },
        });
      }
      return new Response('Not found', { status: 404 });
    }

    const ip = request.headers.get('cf-connecting-ip') ?? 'unknown';
    const peers = this.collectPeers();
    const sameIp = [...peers.values()].filter((peer) => peer.ip === ip).length;
    if (peers.size >= MAX_PEERS || sameIp >= MAX_CONNECTIONS_PER_IP) {
      return new Response('Too Many Connections', { status: 429 });
    }

    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    server.serializeAttachment({
      peerId: crypto.randomUUID(),
      ip,
      roomCode: null,
      displayName: '',
      isStreaming: false,
      lastSeen: Date.now(),
      rateTokens: RATE_CAPACITY,
      rateLastRefillAt: Date.now(),
      rateViolations: 0,
    });
    this.state.acceptWebSocket(server);
    await this.scheduleAlarm();
    return new Response(null, { status: 101, webSocket: client });
  }

  async alarm() {
    // Só expira tombstones. Não fechamos peer por silêncio: cliente idle
    // legítimo pode ficar minutos sem mensagem de aplicação (keepalive de
    // 4 min no desktop/web; Android só ping de protocolo, que a API
    // hibernável do DO não expõe). A limpeza de peer acontece no
    // webSocketClose, quando o runtime percebe a queda da conexão.
    const now = Date.now();
    for (const [code, expiresAt] of [...this.ended]) {
      if (expiresAt <= now) {
        this.ended.delete(code);
        await this.state.storage.delete(`ended:${code}`);
      }
    }

    if (this.state.getWebSockets().length > 0 || this.ended.size > 0) {
      await this.state.storage.setAlarm(Date.now() + HEARTBEAT_ALARM_MS);
    }
  }

  async webSocketMessage(ws, raw) {
    const attachment = ws.deserializeAttachment();
    if (!attachment?.peerId) return;
    const peerId = attachment.peerId;
    const text = typeof raw === 'string' ? raw : new TextDecoder().decode(raw);

    // Token bucket por conexão (estado no attachment).
    const now = Date.now();
    const elapsed = Math.max(0, now - (attachment.rateLastRefillAt ?? now));
    let tokens = Math.min(
      RATE_CAPACITY,
      (attachment.rateTokens ?? RATE_CAPACITY) + (elapsed / 1000) * RATE_REFILL_PER_SECOND,
    );
    let violations = attachment.rateViolations ?? 0;
    if (tokens < 1) {
      violations += 1;
      this.updatePeer(ws, {
        rateTokens: tokens,
        rateLastRefillAt: now,
        rateViolations: violations,
      });
      this.sendJson(ws, {
        type: 'error',
        code: 'RATE_LIMITED',
        message: 'Muitas mensagens em pouco tempo. Aguarde um instante.',
      });
      if (violations >= MAX_RATE_VIOLATIONS) {
        try {
          ws.close();
        } catch {
          // já encerrado
        }
      }
      return;
    }
    tokens -= 1;
    this.updatePeer(ws, { rateTokens: tokens, rateLastRefillAt: now, rateViolations: violations });

    const msg = parseClientMessage(text);
    if (!msg) {
      this.sendJson(ws, {
        type: 'error',
        code: 'INVALID_MESSAGE',
        message: 'Invalid signaling message',
      });
      return;
    }

    try {
      await this.handleMessage(ws, peerId, msg);
    } catch (err) {
      console.error('[signaling-worker] failed to handle message:', err?.message ?? err);
      this.sendJson(ws, {
        type: 'error',
        code: 'INTERNAL_ERROR',
        message: 'Erro interno ao processar a mensagem.',
      });
    }
  }

  recordJoinAttempt(ip) {
    const now = Date.now();
    const recent = (this.joinAttempts.get(ip) ?? []).filter((t) => now - t < JOIN_WINDOW_MS);
    if (recent.length >= JOIN_ATTEMPTS_PER_MINUTE) {
      this.joinAttempts.set(ip, recent);
      return false;
    }
    recent.push(now);
    this.joinAttempts.set(ip, recent);
    if (this.joinAttempts.size > 10_000) {
      for (const [key, stamps] of this.joinAttempts) {
        if (stamps.every((t) => now - t >= JOIN_WINDOW_MS)) this.joinAttempts.delete(key);
      }
    }
    return true;
  }

  isRoomEnded(code) {
    const expiresAt = this.ended.get(code);
    if (expiresAt === undefined) return false;
    if (expiresAt <= Date.now()) {
      this.ended.delete(code);
      void this.state.storage.delete(`ended:${code}`);
      return false;
    }
    return true;
  }

  async leaveCurrentRoom(peerId, markEnded) {
    const peers = this.collectPeers();
    const peer = peers.get(peerId);
    if (!peer?.roomCode) return;

    const roomCode = peer.roomCode;
    this.updatePeer(peer.ws, { roomCode: null, isStreaming: false });

    const remaining = this.roomPeers(this.collectPeers(), roomCode);
    if (remaining.length === 0) {
      this.rooms.delete(roomCode);
      await this.state.storage.delete(`room:${roomCode}`);
      if (markEnded) {
        const now = Date.now();
        for (const [code, expiresAt] of [...this.ended]) {
          if (expiresAt <= now) this.ended.delete(code);
        }
        if (this.ended.size >= MAX_ENDED_ROOMS) {
          const oldest = this.ended.keys().next().value;
          if (oldest !== undefined) this.ended.delete(oldest);
        }
        this.ended.set(roomCode, now + ENDED_ROOM_TTL_MS);
        await this.state.storage.put(`ended:${roomCode}`, now + ENDED_ROOM_TTL_MS);
        await this.scheduleAlarm();
      }
      return;
    }

    const payload = JSON.stringify({ type: 'peer-left', peerId });
    for (const other of remaining) {
      try {
        other.ws.send(payload);
      } catch {
        // socket morto, cleanup no close/alarm.
      }
    }
  }

  resolveDisplayName(room, code, rawName) {
    const sanitized = sanitizeDisplayName(rawName);
    if (sanitized) return sanitized;
    const name = `Participante ${room.nextParticipantNumber}`;
    room.nextParticipantNumber += 1;
    this.rooms.set(code, room);
    void this.persistRoom(code);
    return name;
  }

  async handleMessage(ws, peerId, msg) {
    const peers = this.collectPeers();
    const self = peers.get(peerId);
    if (!self) return;

    switch (msg.type) {
      case 'create-room': {
        if (!isSupportedProtocolVersion(msg.protocolVersion)) {
          this.sendJson(ws, {
            type: 'error',
            code: 'UNSUPPORTED_PROTOCOL',
            message: 'Cliente mais novo que o servidor. Atualize o servidor de sinalização.',
          });
          return;
        }
        if (!this.recordJoinAttempt(self.ip)) {
          this.sendJson(ws, {
            type: 'error',
            code: 'RATE_LIMITED',
            message: 'Muitas tentativas de sala. Aguarde um minuto.',
          });
          return;
        }
        if (this.rooms.size >= MAX_ROOMS) {
          this.sendJson(ws, {
            type: 'error',
            code: 'SERVER_FULL',
            message: 'Servidor cheio no momento. Tente novamente mais tarde.',
          });
          return;
        }
        await this.leaveCurrentRoom(peerId, false);
        const code = generateRoomCode(this.rooms, (c) => this.isRoomEnded(c));
        const room = {
          ...(msg.password ? { passwordHash: await hashRoomPassword(msg.password) } : {}),
          nextParticipantNumber: 1,
        };
        this.rooms.set(code, room);
        await this.persistRoom(code);
        const displayName = this.resolveDisplayName(room, code, msg.displayName);
        this.updatePeer(ws, { roomCode: code, displayName, isStreaming: false });
        this.sendJson(ws, {
          type: 'room-created',
          roomCode: code,
          peerId,
          displayName,
          protocolVersion: PROTOCOL_VERSION,
        });
        return;
      }

      case 'join-room': {
        if (!isSupportedProtocolVersion(msg.protocolVersion)) {
          this.sendJson(ws, {
            type: 'error',
            code: 'UNSUPPORTED_PROTOCOL',
            message: 'Cliente mais novo que o servidor. Atualize o servidor de sinalização.',
          });
          return;
        }
        if (!this.recordJoinAttempt(self.ip)) {
          this.sendJson(ws, {
            type: 'error',
            code: 'RATE_LIMITED',
            message: 'Muitas tentativas de sala. Aguarde um minuto.',
          });
          return;
        }

        let room = this.rooms.get(msg.roomCode);
        if (room) {
          if (self.roomCode === msg.roomCode) {
            this.sendJson(ws, {
              type: 'error',
              code: 'ALREADY_IN_ROOM',
              message: 'Você já está nesta sala.',
            });
            return;
          }
          if (this.roomPeers(peers, msg.roomCode).length >= MAX_PARTICIPANTS) {
            this.sendJson(ws, {
              type: 'error',
              code: 'ROOM_FULL',
              message: `Sala cheia (máximo ${MAX_PARTICIPANTS} participantes).`,
            });
            return;
          }
          const expected = room.passwordHash ?? '';
          const provided = msg.password ? await hashRoomPassword(msg.password) : '';
          if (!passwordMatches(expected, provided)) {
            this.sendJson(ws, {
              type: 'error',
              code: 'INVALID_PASSWORD',
              message: 'Senha da sala inválida ou ausente.',
            });
            return;
          }
        }
        if (!room && this.isRoomEnded(msg.roomCode)) {
          this.sendJson(ws, {
            type: 'error',
            code: 'ROOM_ENDED',
            message: 'A sala foi encerrada. Crie ou entre em outra sala.',
          });
          return;
        }
        if (!room && this.rooms.size >= MAX_ROOMS) {
          this.sendJson(ws, {
            type: 'error',
            code: 'SERVER_FULL',
            message: 'Servidor cheio no momento. Tente novamente mais tarde.',
          });
          return;
        }

        await this.leaveCurrentRoom(peerId, false);
        if (!room) {
          room = {
            ...(msg.password ? { passwordHash: await hashRoomPassword(msg.password) } : {}),
            nextParticipantNumber: 1,
          };
          this.rooms.set(msg.roomCode, room);
          await this.persistRoom(msg.roomCode);
        }

        const freshPeers = this.collectPeers();
        const existingPeers = this.roomPeers(freshPeers, msg.roomCode).map((peer) => ({
          peerId: peer.peerId,
          displayName: peer.displayName,
          isStreaming: peer.isStreaming,
        }));
        const displayName = this.resolveDisplayName(room, msg.roomCode, msg.displayName);
        this.updatePeer(ws, { roomCode: msg.roomCode, displayName, isStreaming: false });

        this.sendJson(ws, {
          type: 'room-joined',
          roomCode: msg.roomCode,
          peerId,
          displayName,
          peers: existingPeers,
          protocolVersion: PROTOCOL_VERSION,
        });
        const joinedPayload = JSON.stringify({
          type: 'peer-joined',
          peer: { peerId, displayName, isStreaming: false },
        });
        for (const other of this.roomPeers(this.collectPeers(), msg.roomCode)) {
          if (other.peerId !== peerId) {
            try {
              other.ws.send(joinedPayload);
            } catch {
              // socket morto, cleanup no close/alarm.
            }
          }
        }
        return;
      }

      case 'stream-state': {
        if (!self.roomCode) {
          this.sendJson(ws, {
            type: 'error',
            code: 'NOT_IN_ROOM',
            message: 'Entre em uma sala primeiro.',
          });
          return;
        }
        if (self.isStreaming === msg.isStreaming) return;
        this.updatePeer(ws, { isStreaming: msg.isStreaming });
        const payload = JSON.stringify({
          type: 'peer-stream-state',
          peerId,
          isStreaming: msg.isStreaming,
        });
        for (const other of this.roomPeers(this.collectPeers(), self.roomCode)) {
          if (other.peerId !== peerId) {
            try {
              other.ws.send(payload);
            } catch {
              // socket morto, cleanup no close/alarm.
            }
          }
        }
        return;
      }

      case 'receiver-state': {
        if (!self.roomCode) {
          this.sendJson(ws, {
            type: 'error',
            code: 'NOT_IN_ROOM',
            message: 'Entre em uma sala primeiro.',
          });
          return;
        }
        const target = peers.get(msg.targetPeerId);
        if (!target || target.roomCode !== self.roomCode || target.peerId === peerId) {
          this.sendJson(ws, {
            type: 'error',
            code: 'TARGET_NOT_FOUND',
            message: 'Participante não encontrado na sala.',
          });
          return;
        }
        if (msg.streamPeerId !== target.peerId) {
          this.sendJson(ws, {
            type: 'error',
            code: 'INVALID_STREAM_PEER',
            message: 'Identificador de transmissão inválido.',
          });
          return;
        }
        this.sendJson(target.ws, {
          type: 'receiver-state',
          fromPeerId: peerId,
          streamPeerId: msg.streamPeerId,
          receiving: msg.receiving,
        });
        return;
      }

      case 'offer':
      case 'answer':
      case 'ice-candidate': {
        if (!self.roomCode) {
          this.sendJson(ws, {
            type: 'error',
            code: 'NOT_IN_ROOM',
            message: 'Entre em uma sala primeiro.',
          });
          return;
        }
        const target = peers.get(msg.targetPeerId);
        if (!target || target.roomCode !== self.roomCode || target.peerId === peerId) {
          this.sendJson(ws, {
            type: 'error',
            code: 'TARGET_NOT_FOUND',
            message: 'Participante não encontrado na sala.',
          });
          return;
        }
        const validStreamPeer =
          msg.type === 'offer'
            ? msg.streamPeerId === peerId
            : msg.type === 'answer'
              ? msg.streamPeerId === target.peerId
              : msg.streamPeerId === peerId || msg.streamPeerId === target.peerId;
        if (!validStreamPeer) {
          this.sendJson(ws, {
            type: 'error',
            code: 'INVALID_STREAM_PEER',
            message: 'Identificador de transmissão inválido.',
          });
          return;
        }
        if (msg.type === 'offer') {
          this.sendJson(target.ws, {
            type: 'offer',
            fromPeerId: peerId,
            streamPeerId: msg.streamPeerId,
            sdp: msg.sdp,
          });
        } else if (msg.type === 'answer') {
          this.sendJson(target.ws, {
            type: 'answer',
            fromPeerId: peerId,
            streamPeerId: msg.streamPeerId,
            sdp: msg.sdp,
          });
        } else {
          this.sendJson(target.ws, {
            type: 'ice-candidate',
            fromPeerId: peerId,
            streamPeerId: msg.streamPeerId,
            candidate: msg.candidate,
          });
        }
        return;
      }

      case 'leave-room': {
        await this.leaveCurrentRoom(peerId, true);
        return;
      }

      default:
        return;
    }
  }

  async webSocketClose(ws) {
    const attachment = ws.deserializeAttachment();
    if (attachment?.peerId) await this.leaveCurrentRoom(attachment.peerId, false);
  }

  async webSocketError(ws) {
    const attachment = ws.deserializeAttachment();
    if (attachment?.peerId) await this.leaveCurrentRoom(attachment.peerId, false);
  }
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === '/healthz' || url.pathname === '/health' || url.pathname === '/') {
      const stub = env.SIGNALING.get(env.SIGNALING.idFromName('global'));
      return stub.fetch(request);
    }
    const upgrade = request.headers.get('Upgrade');
    if (!upgrade || upgrade.toLowerCase() !== 'websocket') {
      return new Response('Not found', { status: 404 });
    }
    const stub = env.SIGNALING.get(env.SIGNALING.idFromName('global'));
    return stub.fetch(request);
  },
};
