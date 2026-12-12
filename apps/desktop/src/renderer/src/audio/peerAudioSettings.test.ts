import { describe, expect, it } from 'vitest';
import type { StorageLike } from '../storage/history';
import {
  DEFAULT_PEER_AUDIO_SETTING,
  MAX_SAVED_PEER_AUDIO_SETTINGS,
  PEER_AUDIO_SETTINGS_KEY,
  clampVolume,
  getPeerAudioSetting,
  loadSavedPeerAudioSettings,
  normalizePeerAudioKey,
  removePeerAudioSetting,
  resolvePeerAudioSetting,
  saveSavedPeerAudioSettings,
  setPeerVolume,
  togglePeerMute,
  upsertSavedPeerAudioSetting,
  type PeerAudioSettingsMap,
} from './peerAudioSettings';

function createMemoryStorage(): StorageLike {
  const store = new Map<string, string>();
  return {
    getItem: (key) => store.get(key) ?? null,
    setItem: (key, value) => {
      store.set(key, value);
    },
    removeItem: (key) => {
      store.delete(key);
    },
  };
}

describe('peerAudioSettings', () => {
  it('clamps volume between 0 and 1 and falls back on non-finite values', () => {
    expect(clampVolume(-0.5)).toBe(0);
    expect(clampVolume(1.5)).toBe(1);
    expect(clampVolume(0.45)).toBe(0.45);
    expect(clampVolume(Number.NaN)).toBe(DEFAULT_PEER_AUDIO_SETTING.volume);
    expect(clampVolume(Number.POSITIVE_INFINITY)).toBe(DEFAULT_PEER_AUDIO_SETTING.volume);
  });

  it('starts new peers muted by default at 50% volume', () => {
    expect(DEFAULT_PEER_AUDIO_SETTING).toEqual({ volume: 0.5, muted: true });
    expect(getPeerAudioSetting({}, 'peer-1')).toEqual({ volume: 0.5, muted: true });
    expect(resolvePeerAudioSetting({}, {}, 'peer-1', 'Alice')).toEqual({
      volume: 0.5,
      muted: true,
    });
  });

  it('updates volume independently per peer and unmutes when volume > 0', () => {
    let map: PeerAudioSettingsMap = {};
    map = setPeerVolume(map, 'peer-1', 0.35);
    map = setPeerVolume(map, 'peer-2', 0.8);

    expect(getPeerAudioSetting(map, 'peer-1')).toEqual({ volume: 0.35, muted: false });
    expect(getPeerAudioSetting(map, 'peer-2')).toEqual({ volume: 0.8, muted: false });

    map = togglePeerMute(map, 'peer-1');
    expect(getPeerAudioSetting(map, 'peer-1')).toEqual({ volume: 0.35, muted: true });
    expect(getPeerAudioSetting(map, 'peer-2')).toEqual({ volume: 0.8, muted: false });

    map = setPeerVolume(map, 'peer-1', 0.6);
    expect(getPeerAudioSetting(map, 'peer-1')).toEqual({ volume: 0.6, muted: false });
  });

  it('preserves muted state when setting volume to 0 and restores default volume when unmuting from 0', () => {
    let map: PeerAudioSettingsMap = {};
    map = setPeerVolume(map, 'peer-1', 0);
    expect(getPeerAudioSetting(map, 'peer-1')).toEqual({ volume: 0, muted: true });

    map = togglePeerMute(map, 'peer-1');
    expect(getPeerAudioSetting(map, 'peer-1')).toEqual({
      volume: DEFAULT_PEER_AUDIO_SETTING.volume,
      muted: false,
    });
  });

  it('resolves session override first, then saved setting by normalized displayName, then default', () => {
    const saved = {
      [normalizePeerAudioKey('Alice')]: { volume: 0.25, muted: false },
    };
    const session = {
      'peer-1': { volume: 0.9, muted: true },
    };

    expect(resolvePeerAudioSetting(session, saved, 'peer-1', 'Alice')).toEqual({
      volume: 0.9,
      muted: true,
    });
    expect(resolvePeerAudioSetting(session, saved, 'peer-2', '  ALICE  ')).toEqual({
      volume: 0.25,
      muted: false,
    });
    expect(resolvePeerAudioSetting(session, saved, 'peer-3', 'Bob')).toEqual(
      DEFAULT_PEER_AUDIO_SETTING,
    );
  });

  it('toggles mute using fallback setting restored from savedByName', () => {
    const fallback = { volume: 0.4, muted: false };
    const next = togglePeerMute({}, 'peer-2', fallback);
    expect(next['peer-2']).toEqual({ volume: 0.4, muted: true });
  });

  it('persists, normalizes, handles malformed JSON, and caps saved peer settings', () => {
    const storage = createMemoryStorage();
    storage.setItem(PEER_AUDIO_SETTINGS_KEY, '{not-json');
    expect(loadSavedPeerAudioSettings(storage)).toEqual({});

    let saved: PeerAudioSettingsMap = {};
    for (let i = 0; i < MAX_SAVED_PEER_AUDIO_SETTINGS + 5; i++) {
      saved = upsertSavedPeerAudioSetting(saved, `User-${i}`, { volume: 0.3, muted: false });
    }
    expect(Object.keys(saved)).toHaveLength(MAX_SAVED_PEER_AUDIO_SETTINGS);
    expect(saved['user-0']).toBeUndefined();
    expect(saved[`user-${MAX_SAVED_PEER_AUDIO_SETTINGS + 4}`]).toEqual({
      volume: 0.3,
      muted: false,
    });

    saveSavedPeerAudioSettings(storage, saved);
    const loaded = loadSavedPeerAudioSettings(storage);
    expect(Object.keys(loaded)).toHaveLength(MAX_SAVED_PEER_AUDIO_SETTINGS);
    expect(loaded[`user-${MAX_SAVED_PEER_AUDIO_SETTINGS + 4}`]).toEqual({
      volume: 0.3,
      muted: false,
    });
  });

  it('removes peer setting without mutating other peers', () => {
    let map: PeerAudioSettingsMap = {};
    map = setPeerVolume(map, 'peer-1', 0.5);
    map = setPeerVolume(map, 'peer-2', 0.7);

    const next = removePeerAudioSetting(map, 'peer-1');
    expect(next).toEqual({ 'peer-2': { volume: 0.7, muted: false } });
    expect(removePeerAudioSetting(next, 'missing')).toBe(next);
  });
});
