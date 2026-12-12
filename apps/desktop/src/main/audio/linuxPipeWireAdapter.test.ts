import { describe, expect, it } from 'vitest';
import {
  buildHostToolEnv,
  buildLinuxCaptureCommand,
  findReplacementAppStream,
  resolveCaptureStallAction,
} from './linuxPipeWireAdapter';

describe('buildHostToolEnv', () => {
  it('strips APPDIR entries from LD_LIBRARY_PATH', () => {
    const env = buildHostToolEnv({
      PATH: '/usr/bin',
      APPDIR: '/tmp/.mount_Salinha123',
      LD_LIBRARY_PATH: '/tmp/.mount_Salinha123/usr/lib:/tmp/.mount_Salinha123:/usr/lib:/opt/lib',
    });

    expect(env.LD_LIBRARY_PATH).toBe('/usr/lib:/opt/lib');
  });

  it('removes LD_LIBRARY_PATH completely when only APPDIR paths exist', () => {
    const env = buildHostToolEnv({
      APPDIR: '/tmp/.mount_Salinha123',
      LD_LIBRARY_PATH: '/tmp/.mount_Salinha123/usr/lib',
    });

    expect(env.LD_LIBRARY_PATH).toBeUndefined();
  });
});

describe('buildLinuxCaptureCommand', () => {
  it('uses pw-record --target 0 with captureNodeName for selective system audio', () => {
    expect(
      buildLinuxCaptureCommand({
        mode: 'system',
        defaultSink: 'alsa_output.usb',
        hasParecord: true,
        hasPwRecord: true,
        captureNodeName: 'salinha-p2p-sys-123-1',
      }),
    ).toEqual({
      command: 'pw-record',
      args: [
        '--raw',
        '--format=f32',
        '--rate=48000',
        '--channels=2',
        '--latency=20ms',
        '--target',
        '0',
        '-P',
        'node.name=salinha-p2p-sys-123-1',
        '-',
      ],
    });
  });

  it('uses parecord @DEFAULT_MONITOR@ for system audio when available', () => {
    expect(
      buildLinuxCaptureCommand({
        mode: 'system',
        defaultSink: 'alsa_output.usb',
        hasParecord: true,
        hasPwRecord: true,
      }),
    ).toEqual({
      command: 'parecord',
      args: [
        '--raw',
        '--format=float32le',
        '--rate=48000',
        '--channels=2',
        '--latency-msec=20',
        '-d',
        '@DEFAULT_MONITOR@',
      ],
    });
  });

  it('falls back to pw-record for system audio when parecord is unavailable', () => {
    expect(
      buildLinuxCaptureCommand({
        mode: 'system',
        defaultSink: 'alsa_output.usb',
        hasParecord: false,
        hasPwRecord: true,
      }),
    ).toEqual({
      command: 'pw-record',
      args: [
        '--raw',
        '--format=f32',
        '--rate=48000',
        '--channels=2',
        '--latency=20ms',
        '-P',
        'stream.capture.sink=true',
        '--target',
        'alsa_output.usb',
        '-',
      ],
    });
  });

  it('prefers pw-record for isolated app capture when available', () => {
    expect(
      buildLinuxCaptureCommand({
        mode: 'app',
        appIndex: 23098,
        defaultSink: 'alsa_output.usb',
        hasParecord: true,
        hasPwRecord: true,
      }),
    ).toEqual({
      command: 'pw-record',
      args: [
        '--raw',
        '--format=f32',
        '--rate=48000',
        '--channels=2',
        '--latency=20ms',
        '-P',
        'stream.capture.sink=true',
        '--target',
        '23098',
        '-',
      ],
    });
  });

  it('falls back to parecord --monitor-stream when pw-record is unavailable', () => {
    expect(
      buildLinuxCaptureCommand({
        mode: 'app',
        appIndex: 23098,
        defaultSink: 'alsa_output.usb',
        hasParecord: true,
        hasPwRecord: false,
      }),
    ).toEqual({
      command: 'parecord',
      args: [
        '--raw',
        '--format=float32le',
        '--rate=48000',
        '--channels=2',
        '--latency-msec=20',
        '--monitor-stream',
        '23098',
      ],
    });
  });

  it('throws on invalid appIndex or missing capture tools', () => {
    expect(() =>
      buildLinuxCaptureCommand({
        mode: 'app',
        appIndex: -1,
        defaultSink: 'alsa_output.usb',
        hasParecord: true,
        hasPwRecord: true,
      }),
    ).toThrow(/inválido/i);

    expect(() =>
      buildLinuxCaptureCommand({
        mode: 'system',
        defaultSink: 'alsa_output.usb',
        hasParecord: false,
        hasPwRecord: false,
      }),
    ).toThrow(/não encontrada/i);
  });
});

describe('resolveCaptureStallAction', () => {
  it('re-syncs links instead of killing selective system capture on idle silence', () => {
    // pw-record --target 0 produces no PCM while no source is linked, so a
    // watchdog stall there is expected idle, not a hung process.
    expect(
      resolveCaptureStallAction({ mode: 'system', captureNodeName: 'salinha-p2p-sys-123-1' }),
    ).toBe('resync-links');
  });

  it('kills and reports modes whose source should produce continuous frames', () => {
    expect(resolveCaptureStallAction({ mode: 'system' })).toBe('kill-and-report');
    expect(resolveCaptureStallAction({ mode: 'app' })).toBe('kill-and-report');
    expect(
      resolveCaptureStallAction({ mode: 'app', captureNodeName: 'salinha-p2p-sys-123-1' }),
    ).toBe('kill-and-report');
  });
});

describe('findReplacementAppStream', () => {
  const apps = [
    { index: 101, appName: 'vesktop', mediaName: 'Playback', pid: '1111', binary: 'vesktop' },
    { index: 202, appName: 'Firefox', mediaName: 'YouTube', pid: '2222', binary: 'firefox' },
  ];

  it('matches by pid first, then binary, then appName', () => {
    expect(findReplacementAppStream(apps, { pid: '2222', binary: 'vesktop' })?.index).toBe(202);
    expect(findReplacementAppStream(apps, { pid: '9999', binary: 'VESKTOP' })?.index).toBe(101);
    expect(findReplacementAppStream(apps, { appName: 'firefox' })?.index).toBe(202);
    expect(
      findReplacementAppStream(apps, { pid: '9999', binary: 'vlc', appName: 'VLC' }),
    ).toBeUndefined();
  });
});
