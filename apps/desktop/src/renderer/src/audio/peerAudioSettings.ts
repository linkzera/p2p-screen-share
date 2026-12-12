import type { StorageLike } from '../storage/history';

export interface PeerAudioSetting {
  volume: number;
  muted: boolean;
}

export type PeerAudioSettingsMap = Record<string, PeerAudioSetting>;

export const PEER_AUDIO_SETTINGS_KEY = 'salinha.audio.peerSettings';
export const MAX_SAVED_PEER_AUDIO_SETTINGS = 50;

export const DEFAULT_PEER_AUDIO_SETTING: PeerAudioSetting = {
  volume: 0.5,
  muted: true,
};

export function clampVolume(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_PEER_AUDIO_SETTING.volume;
  return Math.min(1, Math.max(0, value));
}

export function normalizePeerAudioKey(displayName: string): string {
  return displayName.trim().toLowerCase();
}

export function getPeerAudioSetting(
  map: PeerAudioSettingsMap,
  peerId: string,
): PeerAudioSetting {
  return map[peerId] ?? DEFAULT_PEER_AUDIO_SETTING;
}

/**
 * Resolves effective audio setting for a peer:
 * 1) Current session override by peerId
 * 2) Persisted setting by normalized displayName (survives reconnects/restarts)
 * 3) Default muted setting
 */
export function resolvePeerAudioSetting(
  sessionMap: PeerAudioSettingsMap,
  savedByName: PeerAudioSettingsMap,
  peerId: string,
  displayName?: string,
): PeerAudioSetting {
  if (peerId in sessionMap) {
    return sessionMap[peerId]!;
  }
  if (displayName) {
    const key = normalizePeerAudioKey(displayName);
    if (key && key in savedByName) {
      return savedByName[key]!;
    }
  }
  return DEFAULT_PEER_AUDIO_SETTING;
}

export function setPeerVolume(
  map: PeerAudioSettingsMap,
  peerId: string,
  volume: number,
  fallback: PeerAudioSetting = DEFAULT_PEER_AUDIO_SETTING,
): PeerAudioSettingsMap {
  const clamped = clampVolume(volume);
  const current = map[peerId] ?? fallback;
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
  fallback: PeerAudioSetting = DEFAULT_PEER_AUDIO_SETTING,
): PeerAudioSettingsMap {
  const current = map[peerId] ?? fallback;
  const nextMuted = !current.muted;
  const nextVolume =
    !nextMuted && current.volume === 0 ? DEFAULT_PEER_AUDIO_SETTING.volume : current.volume;
  return {
    ...map,
    [peerId]: {
      volume: nextVolume,
      muted: nextMuted,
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

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function loadSavedPeerAudioSettings(storage: StorageLike | null): PeerAudioSettingsMap {
  if (!storage) return {};
  try {
    const raw = storage.getItem(PEER_AUDIO_SETTINGS_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!isPlainRecord(parsed)) return {};

    const result: PeerAudioSettingsMap = {};
    for (const [rawKey, rawVal] of Object.entries(parsed)) {
      const key = normalizePeerAudioKey(rawKey);
      if (!key || !isPlainRecord(rawVal)) continue;
      if (typeof rawVal.muted !== 'boolean' || typeof rawVal.volume !== 'number') continue;
      result[key] = {
        volume: clampVolume(rawVal.volume),
        muted: rawVal.muted,
      };
    }
    return result;
  } catch {
    return {};
  }
}

function capSavedPeerAudioSettings(map: PeerAudioSettingsMap): PeerAudioSettingsMap {
  const entries = Object.entries(map);
  if (entries.length <= MAX_SAVED_PEER_AUDIO_SETTINGS) {
    return map;
  }
  return Object.fromEntries(entries.slice(-MAX_SAVED_PEER_AUDIO_SETTINGS));
}

export function saveSavedPeerAudioSettings(
  storage: StorageLike | null,
  map: PeerAudioSettingsMap,
): void {
  if (!storage) return;
  try {
    storage.setItem(PEER_AUDIO_SETTINGS_KEY, JSON.stringify(capSavedPeerAudioSettings(map)));
  } catch {
    // Ignore storage quota or private mode errors
  }
}

export function upsertSavedPeerAudioSetting(
  savedByName: PeerAudioSettingsMap,
  displayName: string | undefined,
  setting: PeerAudioSetting,
): PeerAudioSettingsMap {
  const key = displayName ? normalizePeerAudioKey(displayName) : '';
  if (!key) return savedByName;
  const { [key]: _, ...rest } = savedByName;
  return capSavedPeerAudioSettings({
    ...rest,
    [key]: {
      volume: clampVolume(setting.volume),
      muted: setting.muted,
    },
  });
}
