import { describe, expect, it } from 'vitest';
import { assertValidSignalingUrl, parseSignalingUrl } from './signalingUrl';

describe('parseSignalingUrl', () => {
  it('accepts ws/wss urls and normalizes the root path', () => {
    expect(parseSignalingUrl('ws://localhost:8787')).toEqual({
      url: 'ws://localhost:8787',
      hostname: 'localhost',
      isSecure: true,
      isLocalhost: true,
    });
    expect(parseSignalingUrl('  wss://salinha.example.com  ')?.url).toBe(
      'wss://salinha.example.com',
    );
    expect(parseSignalingUrl('wss://salinha.example.com')?.isSecure).toBe(true);
    expect(parseSignalingUrl('ws://salinha.example.com')?.isSecure).toBe(false);
    expect(parseSignalingUrl('ws://127.0.0.1:8787')?.isLocalhost).toBe(true);
  });

  it('rejects non-websocket schemes, credentials and malformed urls', () => {
    expect(parseSignalingUrl('')).toBeNull();
    expect(parseSignalingUrl('   ')).toBeNull();
    expect(parseSignalingUrl('http://localhost:8787')).toBeNull();
    expect(parseSignalingUrl('https://example.com')).toBeNull();
    expect(parseSignalingUrl('ftp://example.com')).toBeNull();
    expect(parseSignalingUrl('ws://user:pass@example.com')).toBeNull();
    expect(parseSignalingUrl('ws://')).toBeNull();
    expect(parseSignalingUrl('não é url')).toBeNull();
    expect(parseSignalingUrl(`ws://${'a'.repeat(600)}.com`)).toBeNull();
  });

  it('assertValidSignalingUrl throws a helpful error', () => {
    expect(() => assertValidSignalingUrl('http://localhost:8787')).toThrow(/inválida/i);
    expect(assertValidSignalingUrl('wss://ok.example.com').url).toBe('wss://ok.example.com');
  });
});
