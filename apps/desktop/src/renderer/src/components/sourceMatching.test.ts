import { describe, expect, it } from 'vitest';
import type { AudioSourcesInfo } from '../../../main/audio/types';
import { findMatchingAppIndex } from './sourceMatching';

const sampleAudioInfo: AudioSourcesInfo = {
  platform: 'linux',
  captureMethod: 'pcm-ipc',
  supportsSystemAudio: true,
  supportsAppIsolation: true,
  defaultSinkName: 'alsa_output.usb',
  apps: [
    { index: 23098, appName: 'vesktop', mediaName: 'Playback', pid: '123', binary: 'vesktop' },
    { index: 25081, appName: 'Firefox', mediaName: 'YouTube', pid: '456', binary: 'firefox' },
  ],
};

describe('findMatchingAppIndex', () => {
  it('returns matching app index when window title matches appName or binary', () => {
    expect(findMatchingAppIndex('YouTube — Mozilla Firefox', sampleAudioInfo)).toBe(25081);
    expect(findMatchingAppIndex('vesktop - Discord', sampleAudioInfo)).toBe(23098);
  });

  it('returns undefined when no app matches instead of guessing the first stream', () => {
    expect(findMatchingAppIndex('Hollow Knight (Wine)', sampleAudioInfo)).toBeUndefined();
    expect(findMatchingAppIndex('Firefox', null)).toBeUndefined();
  });
});
