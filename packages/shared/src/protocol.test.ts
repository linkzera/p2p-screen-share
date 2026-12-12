import { describe, expect, it } from 'vitest';
import {
  MAX_DISPLAY_NAME_LENGTH,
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

    expect(
      parseClientMessage(JSON.stringify({ type: 'create-room', displayName: '   ' })),
    ).toEqual({
      type: 'create-room',
    });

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
