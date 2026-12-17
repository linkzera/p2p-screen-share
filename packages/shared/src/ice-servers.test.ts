import { describe, expect, it } from 'vitest';
import {
  DEFAULT_PUBLIC_STUN_ICE_SERVERS,
  parseIceServersJson,
  validateIceServersJson,
} from './ice-servers.js';

describe('ice-servers', () => {
  it('accepts STUN and TURN entries', () => {
    const parsed = validateIceServersJson([
      { urls: 'stun:stun.l.google.com:19302' },
      {
        urls: ['turn:relay.example.com:3478', 'turns:relay.example.com:5349'],
        username: 'u',
        credential: 'p',
      },
    ]);
    expect(parsed).not.toBeNull();
    expect(parsed).toHaveLength(2);
  });

  it('rejects invalid urls and half-credentials', () => {
    expect(validateIceServersJson([{ urls: 'http://bad' }])).toBeNull();
    expect(validateIceServersJson([{ urls: 'turn:x', username: 'only' }])).toBeNull();
  });

  it('parses JSON string and exposes default STUN list', () => {
    const json = JSON.stringify(DEFAULT_PUBLIC_STUN_ICE_SERVERS);
    expect(parseIceServersJson(json)?.length).toBe(2);
  });
});
