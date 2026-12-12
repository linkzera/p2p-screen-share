export const MAX_PARTICIPANTS = 7;
export const ROOM_CODE_LENGTH = 6;
export const MIN_ROOM_CODE_LENGTH = 3;
export const MAX_ROOM_CODE_LENGTH = 20;
export const MAX_DISPLAY_NAME_LENGTH = 32;

export interface PeerInfo {
  peerId: string;
  displayName: string;
  isStreaming: boolean;
}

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
  | { type: 'create-room'; displayName?: string }
  | { type: 'join-room'; roomCode: string; displayName?: string }
  | { type: 'stream-state'; isStreaming: boolean }
  | { type: 'offer'; targetPeerId: string; streamPeerId: string; sdp: SessionDescriptionPayload }
  | { type: 'answer'; targetPeerId: string; streamPeerId: string; sdp: SessionDescriptionPayload }
  | {
      type: 'ice-candidate';
      targetPeerId: string;
      streamPeerId: string;
      candidate: IceCandidatePayload;
    }
  | { type: 'leave-room' };

export type ServerMessage =
  | { type: 'room-created'; roomCode: string; peerId: string; displayName: string }
  | {
      type: 'room-joined';
      roomCode: string;
      peerId: string;
      displayName: string;
      peers: PeerInfo[];
    }
  | { type: 'peer-joined'; peer: PeerInfo }
  | { type: 'peer-left'; peerId: string }
  | { type: 'peer-stream-state'; peerId: string; isStreaming: boolean }
  | { type: 'offer'; fromPeerId: string; streamPeerId: string; sdp: SessionDescriptionPayload }
  | { type: 'answer'; fromPeerId: string; streamPeerId: string; sdp: SessionDescriptionPayload }
  | {
      type: 'ice-candidate';
      fromPeerId: string;
      streamPeerId: string;
      candidate: IceCandidatePayload;
    }
  | { type: 'error'; code: string; message: string };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

export function sanitizeDisplayName(name: unknown): string {
  if (typeof name !== 'string') return '';
  return name.trim().slice(0, MAX_DISPLAY_NAME_LENGTH);
}

function isValidPeerInfo(value: unknown): value is PeerInfo {
  return (
    isRecord(value) &&
    isNonEmptyString(value.peerId) &&
    isNonEmptyString(value.displayName) &&
    typeof value.isStreaming === 'boolean'
  );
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
  return /^[A-Z0-9][A-Z0-9_-]{2,19}$/.test(code);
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
    case 'create-room': {
      if (parsed.displayName !== undefined && typeof parsed.displayName !== 'string') {
        return null;
      }
      const displayName = sanitizeDisplayName(parsed.displayName);
      return displayName ? { type: 'create-room', displayName } : { type: 'create-room' };
    }
    case 'leave-room':
      return { type: 'leave-room' };
    case 'join-room': {
      if (typeof parsed.roomCode !== 'string') return null;
      if (parsed.displayName !== undefined && typeof parsed.displayName !== 'string') {
        return null;
      }
      const roomCode = normalizeRoomCode(parsed.roomCode);
      if (!isValidRoomCode(roomCode)) return null;
      const displayName = sanitizeDisplayName(parsed.displayName);
      return displayName
        ? { type: 'join-room', roomCode, displayName }
        : { type: 'join-room', roomCode };
    }
    case 'stream-state': {
      if (typeof parsed.isStreaming !== 'boolean') return null;
      return { type: 'stream-state', isStreaming: parsed.isStreaming };
    }
    case 'offer': {
      if (
        !isNonEmptyString(parsed.targetPeerId) ||
        !isNonEmptyString(parsed.streamPeerId) ||
        !isValidSdp(parsed.sdp, 'offer')
      ) {
        return null;
      }
      return {
        type: 'offer',
        targetPeerId: parsed.targetPeerId,
        streamPeerId: parsed.streamPeerId,
        sdp: parsed.sdp,
      };
    }
    case 'answer': {
      if (
        !isNonEmptyString(parsed.targetPeerId) ||
        !isNonEmptyString(parsed.streamPeerId) ||
        !isValidSdp(parsed.sdp, 'answer')
      ) {
        return null;
      }
      return {
        type: 'answer',
        targetPeerId: parsed.targetPeerId,
        streamPeerId: parsed.streamPeerId,
        sdp: parsed.sdp,
      };
    }
    case 'ice-candidate': {
      if (
        !isNonEmptyString(parsed.targetPeerId) ||
        !isNonEmptyString(parsed.streamPeerId) ||
        !isValidIceCandidate(parsed.candidate)
      ) {
        return null;
      }
      return {
        type: 'ice-candidate',
        targetPeerId: parsed.targetPeerId,
        streamPeerId: parsed.streamPeerId,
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
      if (
        !isNonEmptyString(parsed.roomCode) ||
        !isNonEmptyString(parsed.peerId) ||
        !isNonEmptyString(parsed.displayName)
      ) {
        return null;
      }
      return {
        type: 'room-created',
        roomCode: parsed.roomCode,
        peerId: parsed.peerId,
        displayName: parsed.displayName,
      };
    case 'room-joined':
      if (
        !isNonEmptyString(parsed.roomCode) ||
        !isNonEmptyString(parsed.peerId) ||
        !isNonEmptyString(parsed.displayName) ||
        !Array.isArray(parsed.peers) ||
        !parsed.peers.every(isValidPeerInfo)
      ) {
        return null;
      }
      return {
        type: 'room-joined',
        roomCode: parsed.roomCode,
        peerId: parsed.peerId,
        displayName: parsed.displayName,
        peers: parsed.peers,
      };
    case 'peer-joined':
      if (!isValidPeerInfo(parsed.peer)) return null;
      return { type: 'peer-joined', peer: parsed.peer };
    case 'peer-left':
      if (!isNonEmptyString(parsed.peerId)) return null;
      return { type: 'peer-left', peerId: parsed.peerId };
    case 'peer-stream-state':
      if (!isNonEmptyString(parsed.peerId) || typeof parsed.isStreaming !== 'boolean') {
        return null;
      }
      return { type: 'peer-stream-state', peerId: parsed.peerId, isStreaming: parsed.isStreaming };
    case 'offer':
      if (
        !isNonEmptyString(parsed.fromPeerId) ||
        !isNonEmptyString(parsed.streamPeerId) ||
        !isValidSdp(parsed.sdp, 'offer')
      ) {
        return null;
      }
      return {
        type: 'offer',
        fromPeerId: parsed.fromPeerId,
        streamPeerId: parsed.streamPeerId,
        sdp: parsed.sdp,
      };
    case 'answer':
      if (
        !isNonEmptyString(parsed.fromPeerId) ||
        !isNonEmptyString(parsed.streamPeerId) ||
        !isValidSdp(parsed.sdp, 'answer')
      ) {
        return null;
      }
      return {
        type: 'answer',
        fromPeerId: parsed.fromPeerId,
        streamPeerId: parsed.streamPeerId,
        sdp: parsed.sdp,
      };
    case 'ice-candidate':
      if (
        !isNonEmptyString(parsed.fromPeerId) ||
        !isNonEmptyString(parsed.streamPeerId) ||
        !isValidIceCandidate(parsed.candidate)
      ) {
        return null;
      }
      return {
        type: 'ice-candidate',
        fromPeerId: parsed.fromPeerId,
        streamPeerId: parsed.streamPeerId,
        candidate: parsed.candidate,
      };
    case 'error':
      if (!isNonEmptyString(parsed.code) || !isNonEmptyString(parsed.message)) return null;
      return { type: 'error', code: parsed.code, message: parsed.message };
    default:
      return null;
  }
}
