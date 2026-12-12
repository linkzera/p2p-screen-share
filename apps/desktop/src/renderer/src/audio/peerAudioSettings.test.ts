import { describe, expect, it } from 'vitest';
import {
  DEFAULT_PEER_AUDIO_SETTING,
  clampVolume,
  getPeerAudioSetting,
  removePeerAudioSetting,
  setPeerVolume,
  togglePeerMute,
  type PeerAudioSettingsMap,
} from './peerAudioSettings';

describe('peerAudioSettings', () => {
  it('clamps volume between 0 and 1 and falls back on non-finite values', () => {
    expect(clampVolume(-0.5)).toBe(0);
    expect(clampVolume(1.5)).toBe(1);
    expect(clampVolume(0.45)).toBe(0.45);
    expect(clampVolume(Number.NaN)).toBe(1);
    expect(clampVolume(Number.POSITIVE_INFINITY)).toBe(1);
  });

  it('returns default setting when peer is absent', () => {
    expect(getPeerAudioSetting({}, 'peer-1')).toEqual(DEFAULT_PEER_AUDIO_SETTING);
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

  it('preserves muted state when setting volume to 0', () => {
    let map: PeerAudioSettingsMap = {};
    map = togglePeerMute(map, 'peer-1');
    map = setPeerVolume(map, 'peer-1', 0);
    expect(getPeerAudioSetting(map, 'peer-1')).toEqual({ volume: 0, muted: true });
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
