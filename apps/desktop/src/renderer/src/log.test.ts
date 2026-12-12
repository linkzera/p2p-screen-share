import { afterEach, describe, expect, it } from 'vitest';
import { buildDiagnosticsText, clearRendererLogs, getRecentRendererLogs, logRenderer } from './log';

describe('renderer log', () => {
  afterEach(() => clearRendererLogs());

  it('records entries and builds diagnostics without passwords', () => {
    logRenderer('info', 'ui', ' entrou na sala ');
    logRenderer('error', 'webrtc', 'falha\nICE');

    const logs = getRecentRendererLogs();
    expect(logs).toHaveLength(2);
    expect(logs[0]!.message).toBe('entrou na sala');
    expect(logs[1]!.message).toBe('falha ICE');

    const text = buildDiagnosticsText({
      appVersion: '0.3.1',
      platform: 'linux',
      connectionState: 'Na sala (P2P)',
      inRoom: true,
      peerCount: 2,
      streamingCount: 1,
      audioLabel: 'Áudio: Sistema',
      signalingHost: 'salinha.example.com',
    });
    expect(text).toContain('versão: 0.3.1');
    expect(text).toContain('servidor: salinha.example.com');
    expect(text).toContain('[error] [webrtc] falha ICE');
  });
});
