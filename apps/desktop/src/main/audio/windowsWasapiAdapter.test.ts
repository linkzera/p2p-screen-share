import { describe, expect, it, vi } from 'vitest';

vi.mock('electron', () => ({
  app: { isPackaged: false },
}));

import {
  buildExcludeAppArgs,
  buildWindowsCaptureArgs,
  extractHwndFromVideoSourceId,
  parseWindowsAudioApps,
  parseWindowsBuildNumber,
  supportsWindowsProcessLoopback,
} from './windowsWasapiAdapter';

describe('windowsWasapiAdapter', () => {
  it('parses Windows build numbers and checks minimum build 19041', () => {
    expect(parseWindowsBuildNumber('10.0.22631')).toBe(22631);
    expect(parseWindowsBuildNumber('10.0.19041')).toBe(19041);
    expect(parseWindowsBuildNumber('10.0.18363')).toBe(18363);
    expect(parseWindowsBuildNumber('6.15.0')).toBe(0);
    expect(parseWindowsBuildNumber('invalid')).toBeNull();

    expect(supportsWindowsProcessLoopback('10.0.22631')).toBe(true);
    expect(supportsWindowsProcessLoopback('10.0.19041')).toBe(true);
    expect(supportsWindowsProcessLoopback('10.0.18363')).toBe(false);
    expect(supportsWindowsProcessLoopback('6.15.0')).toBe(false);
  });

  it('extracts HWND from Electron window videoSourceId', () => {
    expect(extractHwndFromVideoSourceId('window:655480:0')).toBe('655480');
    expect(extractHwndFromVideoSourceId('window:12345:1')).toBe('12345');
    expect(extractHwndFromVideoSourceId('screen:0:0')).toBeNull();
    expect(extractHwndFromVideoSourceId(undefined)).toBeNull();
  });

  it('parses valid helper JSON and ignores malformed entries', () => {
    const stdout = JSON.stringify([
      {
        index: 4120,
        pid: '4120',
        appName: 'Spotify',
        mediaName: 'Spotify Premium',
        binary: 'Spotify.exe',
        hwnds: ['655480', 'invalid-hwnd'],
        hasAudio: true,
      },
      { index: 0, appName: 'System Idle' },
      { index: 999, appName: '   ' },
      'bad-item',
    ]);

    expect(parseWindowsAudioApps(stdout)).toEqual([
      {
        index: 4120,
        pid: '4120',
        appName: 'Spotify',
        mediaName: 'Spotify Premium',
        binary: 'Spotify.exe',
        hwnds: ['655480'],
      },
    ]);

    expect(parseWindowsAudioApps('{not-json')).toEqual([]);
    expect(parseWindowsAudioApps('{"not":"array"}')).toEqual([]);
  });

  it('builds capture args for system, pid, appIndex, and videoSourceId HWND fallback', () => {
    expect(buildWindowsCaptureArgs({ mode: 'system' }, 9999)).toEqual([
      '--capture-exclude-pid',
      '9999',
      ...buildExcludeAppArgs(),
    ]);

    expect(buildWindowsCaptureArgs({ mode: 'app', pid: '4120', appIndex: 4120 }, 9999)).toEqual([
      '--capture-pid',
      '4120',
    ]);

    expect(buildWindowsCaptureArgs({ mode: 'app', appIndex: 5100 }, 9999)).toEqual([
      '--capture-pid',
      '5100',
    ]);

    expect(
      buildWindowsCaptureArgs({ mode: 'app', videoSourceId: 'window:655480:0' }, 9999),
    ).toEqual(['--capture-hwnd', '655480']);

    expect(() => buildWindowsCaptureArgs({ mode: 'app' }, 9999)).toThrow();
  });
});
