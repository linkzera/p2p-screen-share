export const MAX_VIEWERS = 6;
export const ROOM_CODE_LENGTH = 6;

export interface SessionDescriptionPayload {
  type: 'offer' | 'answer';
  sdp: string;
}

export interface IceCandidatePayload {
  candidate: string;
  sdpMid?: string | null;
  sdpMLineIndex?: number | null;
  usernameFragment?: string | null;
}

export type ClientMessage =
  | { type: 'create-room' }
  | { type: 'join-room'; roomCode: string }
  | { type: 'offer'; targetPeerId: string; sdp: SessionDescriptionPayload }
  | { type: 'answer'; targetPeerId: string; sdp: SessionDescriptionPayload }
  | { type: 'ice-candidate'; targetPeerId: string; candidate: IceCandidatePayload }
  | { type: 'leave-room' };

export type ServerMessage =
  | { type: 'room-created'; roomCode: string; peerId: string }
  | { type: 'room-joined'; roomCode: string; peerId: string; broadcasterId: string }
  | { type: 'peer-joined'; peerId: string }
  | { type: 'peer-left'; peerId: string }
  | { type: 'offer'; fromPeerId: string; sdp: SessionDescriptionPayload }
  | { type: 'answer'; fromPeerId: string; sdp: SessionDescriptionPayload }
  | { type: 'ice-candidate'; fromPeerId: string; candidate: IceCandidatePayload }
  | { type: 'broadcaster-left' }
  | { type: 'error'; code: string; message: string };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

function isValidSdp(value: unknown, expectedType: 'offer' | 'answer'): value is SessionDescriptionPayload {
  return (
    isRecord(value) &&
    value.type === expectedType &&
    typeof value.sdp === 'string' &&
    value.sdp.length > 0
  );
}

function isValidIceCandidate(value: unknown): value is IceCandidatePayload {
  if (!isRecord(value) || typeof value.candidate !== 'string') {
    return false;
  }
  if (value.sdpMid !== undefined && value.sdpMid !== null && typeof value.sdpMid !== 'string') {
    return false;
  }
  if (
    value.sdpMLineIndex !== undefined &&
    value.sdpMLineIndex !== null &&
    typeof value.sdpMLineIndex !== 'number'
  ) {
    return false;
  }
  if (
    value.usernameFragment !== undefined &&
    value.usernameFragment !== null &&
    typeof value.usernameFragment !== 'string'
  ) {
    return false;
  }
  return true;
}

export function normalizeRoomCode(code: string): string {
  return code.trim().toUpperCase();
}

export function isValidRoomCode(code: string): boolean {
  return /^[A-Z0-9]{6}$/.test(code);
}

/**
 * Validates and parses a raw JSON string into a typed ClientMessage.
 * Returns null if the JSON is malformed or does not match the protocol.
 */
export function parseClientMessage(raw: string): ClientMessage | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }

  if (!isRecord(parsed) || typeof parsed.type !== 'string') {
    return null;
  }

  switch (parsed.type) {
    case 'create-room':
      return { type: 'create-room' };
    case 'leave-room':
      return { type: 'leave-room' };
    case 'join-room': {
      if (typeof parsed.roomCode !== 'string') return null;
      const roomCode = normalizeRoomCode(parsed.roomCode);
      if (!isValidRoomCode(roomCode)) return null;
      return { type: 'join-room', roomCode };
    }
    case 'offer': {
      if (!isNonEmptyString(parsed.targetPeerId) || !isValidSdp(parsed.sdp, 'offer')) {
        return null;
      }
      return { type: 'offer', targetPeerId: parsed.targetPeerId, sdp: parsed.sdp };
    }
    case 'answer': {
      if (!isNonEmptyString(parsed.targetPeerId) || !isValidSdp(parsed.sdp, 'answer')) {
        return null;
      }
      return { type: 'answer', targetPeerId: parsed.targetPeerId, sdp: parsed.sdp };
    }
    case 'ice-candidate': {
      if (!isNonEmptyString(parsed.targetPeerId) || !isValidIceCandidate(parsed.candidate)) {
        return null;
      }
      return {
        type: 'ice-candidate',
        targetPeerId: parsed.targetPeerId,
        candidate: parsed.candidate,
      };
    }
    default:
      return null;
  }
}

/**
 * Validates and parses a raw JSON string into a typed ServerMessage.
 * Returns null if the JSON is malformed or does not match the protocol.
 */
export function parseServerMessage(raw: string): ServerMessage | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }

  if (!isRecord(parsed) || typeof parsed.type !== 'string') {
    return null;
  }

  switch (parsed.type) {
    case 'room-created':
      if (!isNonEmptyString(parsed.roomCode) || !isNonEmptyString(parsed.peerId)) return null;
      return { type: 'room-created', roomCode: parsed.roomCode, peerId: parsed.peerId };
    case 'room-joined':
      if (
        !isNonEmptyString(parsed.roomCode) ||
        !isNonEmptyString(parsed.peerId) ||
        !isNonEmptyString(parsed.broadcasterId)
      ) {
        return null;
      }
      return {
        type: 'room-joined',
        roomCode: parsed.roomCode,
        peerId: parsed.peerId,
        broadcasterId: parsed.broadcasterId,
      };
    case 'peer-joined':
      if (!isNonEmptyString(parsed.peerId)) return null;
      return { type: 'peer-joined', peerId: parsed.peerId };
    case 'peer-left':
      if (!isNonEmptyString(parsed.peerId)) return null;
      return { type: 'peer-left', peerId: parsed.peerId };
    case 'offer':
      if (!isNonEmptyString(parsed.fromPeerId) || !isValidSdp(parsed.sdp, 'offer')) return null;
      return { type: 'offer', fromPeerId: parsed.fromPeerId, sdp: parsed.sdp };
    case 'answer':
      if (!isNonEmptyString(parsed.fromPeerId) || !isValidSdp(parsed.sdp, 'answer')) return null;
      return { type: 'answer', fromPeerId: parsed.fromPeerId, sdp: parsed.sdp };
    case 'ice-candidate':
      if (!isNonEmptyString(parsed.fromPeerId) || !isValidIceCandidate(parsed.candidate)) return null;
      return { type: 'ice-candidate', fromPeerId: parsed.fromPeerId, candidate: parsed.candidate };
    case 'broadcaster-left':
      return { type: 'broadcaster-left' };
    case 'error':
      if (!isNonEmptyString(parsed.code) || !isNonEmptyString(parsed.message)) return null;
      return { type: 'error', code: parsed.code, message: parsed.message };
    default:
      return null;
  }
}
