import { describe, expect, it } from 'vitest';
import { isEchoExcludedApp, parseLinuxProcStatPpid } from './excludedApps';

describe('isEchoExcludedApp', () => {
  it('excludes Discord variants, Vesktop, Salinha, Vesalinha, and @p2pdesktop', () => {
    expect(isEchoExcludedApp({ appName: 'Discord', binary: 'Discord.exe' })).toBe(true);
    expect(isEchoExcludedApp({ appName: 'DiscordPTB', binary: 'discord-ptb' })).toBe(true);
    expect(isEchoExcludedApp({ appName: 'Discord Canary', binary: 'DiscordCanary.exe' })).toBe(
      true,
    );
    expect(
      isEchoExcludedApp({ appName: 'Discord Development', binary: 'DiscordDevelopment' }),
    ).toBe(true);
    expect(isEchoExcludedApp({ appName: 'vesktop', binary: 'vesktop' })).toBe(true);
    expect(isEchoExcludedApp({ appName: 'Salinha P2P', binary: 'Salinha P2P.exe' })).toBe(true);
    expect(isEchoExcludedApp({ appName: 'Vesalinha', binary: 'vesalinha' })).toBe(true);
    expect(isEchoExcludedApp({ appName: 'Chromium', binary: '@p2pdesktop' })).toBe(true);
    expect(isEchoExcludedApp({ nodeName: 'vesktop', binary: '/opt/vesktop/vesktop' })).toBe(true);
  });

  it('excludes our own process and its child processes via selfPid and ancestorPids', () => {
    expect(isEchoExcludedApp({ appName: 'Chromium', pid: '1000', selfPid: 1000 })).toBe(true);
    expect(
      isEchoExcludedApp({
        appName: 'Chromium',
        binary: 'electron',
        pid: '1005',
        selfPid: 1000,
        ancestorPids: new Set([1001, 1000]),
      }),
    ).toBe(true);
  });

  it('excludes Electron/Chromium wrapper processes whose cmdline points to an excluded app', () => {
    expect(
      isEchoExcludedApp({
        appName: 'Chromium',
        binary: 'electron',
        cmdline: '/usr/lib/electron/electron /opt/vesktop/resources/app.asar --type=utility',
      }),
    ).toBe(true);

    expect(
      isEchoExcludedApp({
        appName: 'Chromium',
        binary: null,
        cmdline: '/proc/self/exe --user-data-dir=/home/link/.config/@p2p/desktop',
      }),
    ).toBe(true);
  });

  it('does not exclude unrelated apps such as Firefox, Spotify, or games', () => {
    expect(
      isEchoExcludedApp({
        appName: 'Firefox',
        binary: 'firefox',
        nodeName: 'Firefox',
        cmdline: '/usr/lib/firefox/firefox https://discord.com/app',
        pid: '2222',
        selfPid: 1000,
        ancestorPids: new Set([1]),
      }),
    ).toBe(false);

    expect(isEchoExcludedApp({ appName: 'Spotify', binary: 'Spotify.exe' })).toBe(false);
    expect(isEchoExcludedApp({ appName: 'Elden Ring', binary: 'eldenring.exe' })).toBe(false);
  });

  it('never inspects mediaName even if passed on extra fields', () => {
    const candidate = {
      appName: 'Firefox',
      binary: 'firefox',
      mediaName: 'Discord - Voice Tutorial',
    };
    expect(isEchoExcludedApp(candidate)).toBe(false);
  });
});

describe('parseLinuxProcStatPpid', () => {
  it('parses ppid even when comm contains spaces and parentheses', () => {
    const stat = '132491 (Web Content (1)) S 131603 131603 131603 0 -1 4194304 4213';
    expect(parseLinuxProcStatPpid(stat)).toBe(131603);
  });

  it('returns null for malformed stat lines', () => {
    expect(parseLinuxProcStatPpid('')).toBeNull();
    expect(parseLinuxProcStatPpid('1234 (no-end')).toBeNull();
    expect(parseLinuxProcStatPpid('1234 (app) S invalid')).toBeNull();
  });
});
