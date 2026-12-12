export const SIGNALING_URLS_KEY = 'salinha.history.signalingUrls';
export const ROOM_CODES_KEY = 'salinha.history.roomCodes';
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
    return parsed.filter((item): item is string => typeof item === 'string' && item.trim().length > 0);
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
