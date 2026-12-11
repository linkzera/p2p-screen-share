import { describe, expect, it } from 'vitest';
import {
  isValidRoomCode,
  normalizeRoomCode,
  parseClientMessage,
  parseServerMessage,
} from './protocol.js';

describe('protocol', () => {
  it('normalizes and validates room codes', () => {
    expect(normalizeRoomCode(' ab12cd ')).toBe('AB12CD');
    expect(isValidRoomCode('AB12CD')).toBe(true);
    expect(isValidRoomCode('AB12C')).toBe(false);
    expect(isValidRoomCode('AB12-D')).toBe(false);
  });

  it('parses valid client messages', () => {
    expect(parseClientMessage(JSON.stringify({ type: 'create-room' }))).toEqual({
      type: 'create-room',
    });

    expect(parseClientMessage(JSON.stringify({ type: 'join-room', roomCode: 'abc123' }))).toEqual({
      type: 'join-room',
      roomCode: 'ABC123',
    });

    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'offer',
          targetPeerId: 'peer-1',
          sdp: { type: 'offer', sdp: 'v=0...' },
        }),
      ),
    ).toEqual({
      type: 'offer',
      targetPeerId: 'peer-1',
      sdp: { type: 'offer', sdp: 'v=0...' },
    });

    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'ice-candidate',
          targetPeerId: 'peer-1',
          candidate: { candidate: 'candidate:1 1 UDP 123', sdpMid: '0', sdpMLineIndex: 0 },
        }),
      ),
    ).toEqual({
      type: 'ice-candidate',
      targetPeerId: 'peer-1',
      candidate: { candidate: 'candidate:1 1 UDP 123', sdpMid: '0', sdpMLineIndex: 0 },
    });
  });

  it('rejects malformed or invalid client messages', () => {
    expect(parseClientMessage('{invalid')).toBeNull();
    expect(parseClientMessage(JSON.stringify({ type: 'unknown' }))).toBeNull();
    expect(parseClientMessage(JSON.stringify({ type: 'join-room', roomCode: 'BAD' }))).toBeNull();
    expect(
      parseClientMessage(
        JSON.stringify({
          type: 'offer',
          targetPeerId: 'peer-1',
          sdp: { type: 'answer', sdp: 'v=0...' },
        }),
      ),
    ).toBeNull();
  });

  it('parses valid server messages and rejects invalid ones', () => {
    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'room-joined',
          roomCode: 'XYZ789',
          peerId: 'viewer-1',
          broadcasterId: 'host-1',
        }),
      ),
    ).toEqual({
      type: 'room-joined',
      roomCode: 'XYZ789',
      peerId: 'viewer-1',
      broadcasterId: 'host-1',
    });

    expect(parseServerMessage(JSON.stringify({ type: 'broadcaster-left' }))).toEqual({
      type: 'broadcaster-left',
    });

    expect(parseServerMessage(JSON.stringify({ type: 'error', code: 'E1' }))).toBeNull();
  });
});
