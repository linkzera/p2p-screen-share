import { sanitizeDisplayName } from '@p2p/shared';

export const SIGNALING_URLS_KEY = 'salinha.history.signalingUrls';
export const ROOM_CODES_KEY = 'salinha.history.roomCodes';
export const DISPLAY_NAME_KEY = 'salinha.profile.displayName';
export const MAX_SIGNALING_HISTORY = 5;
export const MAX_ROOM_HISTORY = 8;

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export function addToHistory(list: string[], value: string, maxItems: number): string[] {
  const trimmed = value.trim();
  if (!trimmed || maxItems <= 0) return list;
  const filtered = list.filter((item) => item !== trimmed);
  return [trimmed, ...filtered].slice(0, maxItems);
}

export function loadHistory(storage: StorageLike | null, key: string): string[] {
  if (!storage) return [];
  try {
    const raw = storage.getItem(key);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is string => typeof item === 'string' && item.trim().length > 0,
    );
  } catch {
    return [];
  }
}

export function saveHistory(storage: StorageLike | null, key: string, items: string[]): void {
  if (!storage) return;
  try {
    storage.setItem(key, JSON.stringify(items));
  } catch {
    // Ignore storage quota or private mode errors
  }
}

export function clearHistory(storage: StorageLike | null, key: string): void {
  if (!storage) return;
  try {
    storage.removeItem(key);
  } catch {
    // Ignore storage errors
  }
}

export const LOCALHOST_SIGNALING_URL = 'ws://localhost:8787';

/**
 * Picks the initial signaling URL. A user-customized saved URL wins, but a
 * stale saved default (previous build default / localhost) must not shadow a
 * newly shipped default from `import.meta.env.VITE_SIGNALING_URL`.
 */
export function resolveInitialSignalingUrl(
  saved: readonly string[],
  envUrl: string | undefined | null,
): string {
  const env = envUrl?.trim() ? envUrl.trim() : null;
  const custom = saved.find((url) => {
    const trimmed = url.trim();
    return trimmed.length > 0 && trimmed !== env && trimmed !== LOCALHOST_SIGNALING_URL;
  });
  if (custom) return custom.trim();
  if (env) return env;
  const firstSaved = saved.find((url) => url.trim().length > 0);
  return firstSaved?.trim() ?? LOCALHOST_SIGNALING_URL;
}

export function loadDisplayName(storage: StorageLike | null): string {
  if (!storage) return '';
  try {
    return sanitizeDisplayName(storage.getItem(DISPLAY_NAME_KEY) ?? '');
  } catch {
    return '';
  }
}

export function saveDisplayName(storage: StorageLike | null, name: string): void {
  if (!storage) return;
  try {
    const sanitized = sanitizeDisplayName(name);
    if (sanitized) {
      storage.setItem(DISPLAY_NAME_KEY, sanitized);
    } else {
      storage.removeItem(DISPLAY_NAME_KEY);
    }
  } catch {
    // Ignore storage quota or private mode errors
  }
}
