import { describe, expect, it } from 'vitest';
import {
  MAX_DISPLAY_NAME_LENGTH,
  MAX_SDP_LENGTH,
  PROTOCOL_VERSION,
  isSupportedProtocolVersion,
  isValidRoomCode,
  normalizeRoomCode,
  parseClientMessage,
  parseServerMessage,
  sanitizeDisplayName,
} from './protocol.js';

describe('protocol', () => {
  it('normalizes and validates room codes', () => {
    expect(normalizeRoomCode(' ab12cd ')).toBe('AB12CD');
    expect(isValidRoomCode('AB12CD')).toBe(true);
    expect(isValidRoomCode('SALINHA')).toBe(true);
    expect(isValidRoomCode('SALA-DOS-AMIGOS')).toBe(true);
    expect(isValidRoomCode('BOND_26')).toBe(true);
    expect(isValidRoomCode('AB')).toBe(false);
    expect(isValidRoomCode('A'.repeat(21))).toBe(false);
    expect(isValidRoomCode('AB 12')).toBe(false);
    expect(isValidRoomCode('-SALINHA')).toBe(false);
    expect(isValidRoomCode('AB12!D')).toBe(false);
  });

  it('sanitizes display names and truncates to MAX_DISPLAY_NAME_LENGTH', () => {
    expect(sanitizeDisplayName('  Alice  ')).toBe('Alice');
    expect(sanitizeDisplayName('   ')).toBe('');
    expect(sanitizeDisplayName(123)).toBe('');
    const longName = 'A'.repeat(MAX_DISPLAY_NAME_LENGTH + 10);
    expect(sanitizeDisplayName(longName)).toBe('A'.repeat(MAX_DISPLAY_NAME_LENGTH));
  });

  it('strips control and bidi spoofing characters and never splits surrogate pairs', () => {
    expect(sanitizeDisplayName('Al\u202Eice')).toBe('Alice');
    expect(sanitizeDisplayName('A\nB\tC')).toBe('ABC');
    const withEmoji = 'A'.repeat(MAX_DISPLAY_NAME_LENGTH - 1) + '\u{1F600}'.repeat(3);
    const sanitized = sanitizeDisplayName(withEmoji);
    expect([...sanitized]).toHaveLength(MAX_DISPLAY_NAME_LENGTH);
    expect(sanitized.endsWith('\u{1F600}')).toBe(true);
  });

  it('rejects oversized SDP, candidates and ids', () => {
    const bigSdp = 'x'.repeat(MAX_SDP_LENGTH + 1);
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'offer',
          targetPeerId: 'peer-1',
          streamPeerId: 'peer-0',
          sdp: { type: 'offer', sdp: bigSdp },
        }),
      ),
    ).toBeNull();
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'ice-candidate',
          targetPeerId: 'peer-1',
          streamPeerId: 'peer-0',
          candidate: { candidate: 'c'.repeat(3000) },
        }),
      ),
    ).toBeNull();
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'offer',
          targetPeerId: 'p'.repeat(200),
          streamPeerId: 'peer-0',
          sdp: { type: 'offer', sdp: 'v=0' },
        }),
      ),
    ).toBeNull();
  });

  it('parses room password and protocol version, rejecting malformed values', () => {
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'join-room',
          roomCode: 'SALA1',
          password: '  segredo1 ',
          protocolVersion: PROTOCOL_VERSION,
        }),
      ),
    ).toEqual({
      type: 'join-room',
      roomCode: 'SALA1',
      password: 'segredo1',
      protocolVersion: PROTOCOL_VERSION,
    });
    expect(
      parseClientMessage(JSON.stringify({ type: 'join-room', roomCode: 'SALA1', password: 'abc' })),
    ).toBeNull();
    expect(
      parseClientMessage(
        JSON.stringify({ type: 'join-room', roomCode: 'SALA1', protocolVersion: 'um' }),
      ),
    ).toBeNull();
    expect(isSupportedProtocolVersion(undefined)).toBe(true);
    expect(isSupportedProtocolVersion(PROTOCOL_VERSION)).toBe(true);
    expect(isSupportedProtocolVersion(PROTOCOL_VERSION + 1)).toBe(false);
  });

  it('parses receiver-state in both directions', () => {
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'receiver-state',
          targetPeerId: 'peer-1',
          streamPeerId: 'peer-1',
          receiving: false,
        }),
      ),
    ).toEqual({
      type: 'receiver-state',
      targetPeerId: 'peer-1',
      streamPeerId: 'peer-1',
      receiving: false,
    });
    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'receiver-state',
          fromPeerId: 'peer-2',
          streamPeerId: 'peer-1',
          receiving: true,
        }),
      ),
    ).toEqual({
      type: 'receiver-state',
      fromPeerId: 'peer-2',
      streamPeerId: 'peer-1',
      receiving: true,
    });
    expect(
      parseClientMessage(
        JSON.stringify({ type: 'receiver-state', targetPeerId: 'peer-1', streamPeerId: 'peer-1' }),
      ),
    ).toBeNull();
  });

  it('parses valid client messages', () => {
    expect(parseClientMessage(JSON.stringify({ type: 'create-room' }))).toEqual({
      type: 'create-room',
    });

    expect(
      parseClientMessage(JSON.stringify({ type: 'create-room', displayName: '  Host  ' })),
    ).toEqual({
      type: 'create-room',
      displayName: 'Host',
    });

    expect(parseClientMessage(JSON.stringify({ type: 'create-room', displayName: '   ' }))).toEqual(
      {
        type: 'create-room',
      },
    );

    expect(
      parseClientMessage(
        JSON.stringify({ type: 'join-room', roomCode: 'abc123', displayName: 'Bob' }),
      ),
    ).toEqual({
      type: 'join-room',
      roomCode: 'ABC123',
      displayName: 'Bob',
    });

    expect(parseClientMessage(JSON.stringify({ type: 'stream-state', isStreaming: true }))).toEqual(
      {
        type: 'stream-state',
        isStreaming: true,
      },
    );

    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'offer',
          targetPeerId: 'peer-1',
          streamPeerId: 'peer-0',
          sdp: { type: 'offer', sdp: 'v=0...' },
        }),
      ),
    ).toEqual({
      type: 'offer',
      targetPeerId: 'peer-1',
      streamPeerId: 'peer-0',
      sdp: { type: 'offer', sdp: 'v=0...' },
    });

    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'ice-candidate',
          targetPeerId: 'peer-1',
          streamPeerId: 'peer-0',
          candidate: { candidate: 'candidate:1 1 UDP 123', sdpMid: '0', sdpMLineIndex: 0 },
        }),
      ),
    ).toEqual({
      type: 'ice-candidate',
      targetPeerId: 'peer-1',
      streamPeerId: 'peer-0',
      candidate: { candidate: 'candidate:1 1 UDP 123', sdpMid: '0', sdpMLineIndex: 0 },
    });
  });

  it('rejects malformed or invalid client messages', () => {
    expect(parseClientMessage('{invalid')).toBeNull();
    expect(parseClientMessage(JSON.stringify({ type: 'unknown' }))).toBeNull();
    expect(parseClientMessage(JSON.stringify({ type: 'join-room', roomCode: 'AB' }))).toBeNull();
    expect(
      parseClientMessage(JSON.stringify({ type: 'create-room', displayName: 123 })),
    ).toBeNull();
    expect(
      parseClientMessage(JSON.stringify({ type: 'stream-state', isStreaming: 'yes' })),
    ).toBeNull();
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'offer',
          targetPeerId: 'peer-1',
          sdp: { type: 'offer', sdp: 'v=0...' },
        }),
      ),
    ).toBeNull();
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'offer',
          targetPeerId: 'peer-1',
          streamPeerId: 'peer-0',
          sdp: { type: 'answer', sdp: 'v=0...' },
        }),
      ),
    ).toBeNull();
  });

  it('parses valid server messages and rejects invalid ones', () => {
    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'room-created',
          roomCode: 'XYZ789',
          peerId: 'peer-1',
          displayName: 'Participante 1',
        }),
      ),
    ).toEqual({
      type: 'room-created',
      roomCode: 'XYZ789',
      peerId: 'peer-1',
      displayName: 'Participante 1',
    });

    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'room-joined',
          roomCode: 'XYZ789',
          peerId: 'peer-2',
          displayName: 'Bob',
          peers: [{ peerId: 'peer-1', displayName: 'Alice', isStreaming: true }],
        }),
      ),
    ).toEqual({
      type: 'room-joined',
      roomCode: 'XYZ789',
      peerId: 'peer-2',
      displayName: 'Bob',
      peers: [{ peerId: 'peer-1', displayName: 'Alice', isStreaming: true }],
    });

    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'peer-joined',
          peer: { peerId: 'peer-3', displayName: 'Carol', isStreaming: false },
        }),
      ),
    ).toEqual({
      type: 'peer-joined',
      peer: { peerId: 'peer-3', displayName: 'Carol', isStreaming: false },
    });

    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'peer-stream-state',
          peerId: 'peer-3',
          isStreaming: true,
        }),
      ),
    ).toEqual({
      type: 'peer-stream-state',
      peerId: 'peer-3',
      isStreaming: true,
    });

    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'room-joined',
          roomCode: 'XYZ789',
          peerId: 'peer-2',
          displayName: 'Bob',
          peers: [{ peerId: 'peer-1', displayName: 'Alice' }],
        }),
      ),
    ).toBeNull();

    expect(parseServerMessage(JSON.stringify({ type: 'broadcaster-left' }))).toBeNull();
    expect(parseServerMessage(JSON.stringify({ type: 'error', code: 'E1' }))).toBeNull();
  });
});
