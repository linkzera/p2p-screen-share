import { describe, expect, it } from 'vitest';
import {
  AUDIO_MODE_KEY,
  DEFAULT_CAPTURE_PREFERENCES,
  QUALITY_KEY,
  loadCapturePreferences,
  saveCapturePreferences,
  type CapturePreferences,
} from './preferences';

function fakeStorage(initial: Record<string, string> = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => void map.set(key, value),
    removeItem: (key: string) => void map.delete(key),
    map,
  };
}

describe('capture preferences', () => {
  it('round-trips quality and audio mode', () => {
    const storage = fakeStorage();
    const prefs: CapturePreferences = { quality: '1080p60', audioMode: 'app' };
    saveCapturePreferences(storage, prefs);
    expect(storage.map.get(QUALITY_KEY)).toBe('1080p60');
    expect(storage.map.get(AUDIO_MODE_KEY)).toBe('app');
    expect(loadCapturePreferences(storage)).toEqual(prefs);
  });

  it('falls back to defaults for missing or invalid stored values', () => {
    expect(loadCapturePreferences(fakeStorage())).toEqual(DEFAULT_CAPTURE_PREFERENCES);
    expect(
      loadCapturePreferences(fakeStorage({ [QUALITY_KEY]: '4k', [AUDIO_MODE_KEY]: 'surround' })),
    ).toEqual(DEFAULT_CAPTURE_PREFERENCES);
    expect(loadCapturePreferences(null)).toEqual(DEFAULT_CAPTURE_PREFERENCES);
  });

  it('refuses to persist invalid values', () => {
    const storage = fakeStorage();
    saveCapturePreferences(storage, {
      quality: '8k' as CapturePreferences['quality'],
      audioMode: 'app',
    });
    expect(storage.map.has(QUALITY_KEY)).toBe(false);
    expect(storage.map.get(AUDIO_MODE_KEY)).toBe('app');
  });
});
