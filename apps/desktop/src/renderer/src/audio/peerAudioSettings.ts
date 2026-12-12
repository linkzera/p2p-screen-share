export interface PeerAudioSetting {
  volume: number;
  muted: boolean;
}

export type PeerAudioSettingsMap = Record<string, PeerAudioSetting>;

export const DEFAULT_PEER_AUDIO_SETTING: PeerAudioSetting = {
  volume: 1,
  muted: false,
};

export function clampVolume(value: number): number {
  if (!Number.isFinite(value)) return 1;
  return Math.min(1, Math.max(0, value));
}

export function getPeerAudioSetting(
  map: PeerAudioSettingsMap,
  peerId: string,
): PeerAudioSetting {
  return map[peerId] ?? DEFAULT_PEER_AUDIO_SETTING;
}

export function setPeerVolume(
  map: PeerAudioSettingsMap,
  peerId: string,
  volume: number,
): PeerAudioSettingsMap {
  const clamped = clampVolume(volume);
  const current = getPeerAudioSetting(map, peerId);
  return {
    ...map,
    [peerId]: {
      volume: clamped,
      muted: clamped > 0 ? false : current.muted,
    },
  };
}

export function togglePeerMute(
  map: PeerAudioSettingsMap,
  peerId: string,
): PeerAudioSettingsMap {
  const current = getPeerAudioSetting(map, peerId);
  return {
    ...map,
    [peerId]: {
      volume: current.volume,
      muted: !current.muted,
    },
  };
}

export function removePeerAudioSetting(
  map: PeerAudioSettingsMap,
  peerId: string,
): PeerAudioSettingsMap {
  if (!(peerId in map)) return map;
  const { [peerId]: _, ...rest } = map;
  return rest;
}
