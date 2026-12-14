export const MAX_PARTICIPANTS = 7;
export const ROOM_CODE_LENGTH = 6;
export const MIN_ROOM_CODE_LENGTH = 3;
export const MAX_ROOM_CODE_LENGTH = 20;
export const MAX_DISPLAY_NAME_LENGTH = 32;
export const PROTOCOL_VERSION = 1;
export const MAX_SDP_LENGTH = 64_000;
export const MAX_ICE_CANDIDATE_LENGTH = 2_048;
export const MAX_PEER_ID_LENGTH = 128;
export const MIN_ROOM_PASSWORD_LENGTH = 4;
export const MAX_ROOM_PASSWORD_LENGTH = 64;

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
  | { type: 'create-room'; displayName?: string; password?: string; protocolVersion?: number }
  | {
      type: 'join-room';
      roomCode: string;
      displayName?: string;
      password?: string;
      protocolVersion?: number;
    }
  | { type: 'stream-state'; isStreaming: boolean }
  | { type: 'receiver-state'; targetPeerId: string; streamPeerId: string; receiving: boolean }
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
  | {
      type: 'room-created';
      roomCode: string;
      peerId: string;
      displayName: string;
      protocolVersion?: number;
    }
  | {
      type: 'room-joined';
      roomCode: string;
      peerId: string;
      displayName: string;
      peers: PeerInfo[];
      protocolVersion?: number;
    }
  | { type: 'peer-joined'; peer: PeerInfo }
  | { type: 'peer-left'; peerId: string }
  | { type: 'peer-stream-state'; peerId: string; isStreaming: boolean }
  | { type: 'receiver-state'; fromPeerId: string; streamPeerId: string; receiving: boolean }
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

function isValidId(value: unknown): value is string {
  return isNonEmptyString(value) && value.length <= MAX_PEER_ID_LENGTH;
}

/**
 * Removes control characters and Unicode bidi/format spoofing characters, then
 * truncates by code point (never splitting a surrogate pair).
 */
export function sanitizeDisplayName(name: unknown): string {
  if (typeof name !== 'string') return '';
  const cleaned = [...name]
    .filter((ch) => {
      const cp = ch.codePointAt(0) ?? 0;
      if (cp < 0x20 || (cp >= 0x7f && cp <= 0x9f)) return false;
      if (cp === 0x200e || cp === 0x200f || cp === 0xfeff) return false;
      if (cp >= 0x202a && cp <= 0x202e) return false;
      if (cp >= 0x2066 && cp <= 0x2069) return false;
      return true;
    })
    .join('');
  return [...cleaned.trim()].slice(0, MAX_DISPLAY_NAME_LENGTH).join('');
}

/** Returns undefined when absent; returns null when present but malformed. */
function parseProtocolVersion(value: unknown): number | undefined | null {
  if (value === undefined) return undefined;
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 1 || value > 9999) {
    return null;
  }
  return value;
}

/** True when the peer version is absent (legacy) or not newer than we support. */
export function isSupportedProtocolVersion(version: number | undefined): boolean {
  return version === undefined || version <= PROTOCOL_VERSION;
}

function parseOptionalPassword(value: unknown): string | undefined | null {
  if (value === undefined) return undefined;
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  if (trimmed.length < MIN_ROOM_PASSWORD_LENGTH || trimmed.length > MAX_ROOM_PASSWORD_LENGTH) {
    return null;
  }
  return trimmed;
}

function isValidPeerInfo(value: unknown): value is PeerInfo {
  return (
    isRecord(value) &&
    isValidId(value.peerId) &&
    isNonEmptyString(value.displayName) &&
    [...value.displayName].length <= MAX_DISPLAY_NAME_LENGTH &&
    typeof value.isStreaming === 'boolean'
  );
}

function isValidSdp(
  value: unknown,
  expectedType: 'offer' | 'answer',
): value is SessionDescriptionPayload {
  return (
    isRecord(value) &&
    value.type === expectedType &&
    typeof value.sdp === 'string' &&
    value.sdp.length > 0 &&
    value.sdp.length <= MAX_SDP_LENGTH
  );
}

const MAX_ICE_METADATA_LENGTH = 256;

function isValidIceCandidate(value: unknown): value is IceCandidatePayload {
  if (
    !isRecord(value) ||
    typeof value.candidate !== 'string' ||
    value.candidate.length > MAX_ICE_CANDIDATE_LENGTH
  ) {
    return false;
  }
  if (
    value.sdpMid !== undefined &&
    value.sdpMid !== null &&
    (typeof value.sdpMid !== 'string' || value.sdpMid.length > MAX_ICE_METADATA_LENGTH)
  ) {
    return false;
  }
  if (
    value.sdpMLineIndex !== undefined &&
    value.sdpMLineIndex !== null &&
    (typeof value.sdpMLineIndex !== 'number' || !Number.isInteger(value.sdpMLineIndex))
  ) {
    return false;
  }
  if (
    value.usernameFragment !== undefined &&
    value.usernameFragment !== null &&
    (typeof value.usernameFragment !== 'string' ||
      value.usernameFragment.length > MAX_ICE_METADATA_LENGTH)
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
      const password = parseOptionalPassword(parsed.password);
      if (password === null) return null;
      const protocolVersion = parseProtocolVersion(parsed.protocolVersion);
      if (protocolVersion === null) return null;
      const displayName = sanitizeDisplayName(parsed.displayName);
      return {
        type: 'create-room',
        ...(displayName ? { displayName } : {}),
        ...(password ? { password } : {}),
        ...(protocolVersion !== undefined ? { protocolVersion } : {}),
      };
    }
    case 'leave-room':
      return { type: 'leave-room' };
    case 'join-room': {
      if (typeof parsed.roomCode !== 'string') return null;
      if (parsed.displayName !== undefined && typeof parsed.displayName !== 'string') {
        return null;
      }
      const password = parseOptionalPassword(parsed.password);
      if (password === null) return null;
      const protocolVersion = parseProtocolVersion(parsed.protocolVersion);
      if (protocolVersion === null) return null;
      const roomCode = normalizeRoomCode(parsed.roomCode);
      if (!isValidRoomCode(roomCode)) return null;
      const displayName = sanitizeDisplayName(parsed.displayName);
      return {
        type: 'join-room',
        roomCode,
        ...(displayName ? { displayName } : {}),
        ...(password ? { password } : {}),
        ...(protocolVersion !== undefined ? { protocolVersion } : {}),
      };
    }
    case 'stream-state': {
      if (typeof parsed.isStreaming !== 'boolean') return null;
      return { type: 'stream-state', isStreaming: parsed.isStreaming };
    }
    case 'receiver-state': {
      if (
        !isValidId(parsed.targetPeerId) ||
        !isValidId(parsed.streamPeerId) ||
        typeof parsed.receiving !== 'boolean'
      ) {
        return null;
      }
      return {
        type: 'receiver-state',
        targetPeerId: parsed.targetPeerId,
        streamPeerId: parsed.streamPeerId,
        receiving: parsed.receiving,
      };
    }
    case 'offer': {
      if (
        !isValidId(parsed.targetPeerId) ||
        !isValidId(parsed.streamPeerId) ||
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
        !isValidId(parsed.targetPeerId) ||
        !isValidId(parsed.streamPeerId) ||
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
        !isValidId(parsed.targetPeerId) ||
        !isValidId(parsed.streamPeerId) ||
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
    case 'room-created': {
      if (
        !isNonEmptyString(parsed.roomCode) ||
        !isValidId(parsed.peerId) ||
        !isNonEmptyString(parsed.displayName)
      ) {
        return null;
      }
      const protocolVersion = parseProtocolVersion(parsed.protocolVersion);
      if (protocolVersion === null) return null;
      return {
        type: 'room-created',
        roomCode: parsed.roomCode,
        peerId: parsed.peerId,
        displayName: parsed.displayName,
        ...(protocolVersion !== undefined ? { protocolVersion } : {}),
      };
    }
    case 'room-joined': {
      if (
        !isNonEmptyString(parsed.roomCode) ||
        !isValidId(parsed.peerId) ||
        !isNonEmptyString(parsed.displayName) ||
        !Array.isArray(parsed.peers) ||
        parsed.peers.length > MAX_PARTICIPANTS ||
        !parsed.peers.every(isValidPeerInfo)
      ) {
        return null;
      }
      const protocolVersion = parseProtocolVersion(parsed.protocolVersion);
      if (protocolVersion === null) return null;
      return {
        type: 'room-joined',
        roomCode: parsed.roomCode,
        peerId: parsed.peerId,
        displayName: parsed.displayName,
        peers: parsed.peers,
        ...(protocolVersion !== undefined ? { protocolVersion } : {}),
      };
    }
    case 'peer-joined':
      if (!isValidPeerInfo(parsed.peer)) return null;
      return { type: 'peer-joined', peer: parsed.peer };
    case 'peer-left':
      if (!isValidId(parsed.peerId)) return null;
      return { type: 'peer-left', peerId: parsed.peerId };
    case 'peer-stream-state':
      if (!isValidId(parsed.peerId) || typeof parsed.isStreaming !== 'boolean') {
        return null;
      }
      return { type: 'peer-stream-state', peerId: parsed.peerId, isStreaming: parsed.isStreaming };
    case 'receiver-state':
      if (
        !isValidId(parsed.fromPeerId) ||
        !isValidId(parsed.streamPeerId) ||
        typeof parsed.receiving !== 'boolean'
      ) {
        return null;
      }
      return {
        type: 'receiver-state',
        fromPeerId: parsed.fromPeerId,
        streamPeerId: parsed.streamPeerId,
        receiving: parsed.receiving,
      };
    case 'offer':
      if (
        !isValidId(parsed.fromPeerId) ||
        !isValidId(parsed.streamPeerId) ||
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
        !isValidId(parsed.fromPeerId) ||
        !isValidId(parsed.streamPeerId) ||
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
        !isValidId(parsed.fromPeerId) ||
        !isValidId(parsed.streamPeerId) ||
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
      if (
        !isNonEmptyString(parsed.code) ||
        parsed.code.length > 64 ||
        !isNonEmptyString(parsed.message) ||
        parsed.message.length > 512
      ) {
        return null;
      }
      return { type: 'error', code: parsed.code, message: parsed.message };
    default:
      return null;
  }
}
