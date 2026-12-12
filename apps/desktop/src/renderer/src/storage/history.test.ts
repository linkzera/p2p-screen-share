import { describe, expect, it } from 'vitest';
import {
  addToHistory,
  clearHistory,
  loadDisplayName,
  loadHistory,
  resolveInitialSignalingUrl,
  saveDisplayName,
  saveHistory,
  type StorageLike,
} from './history';

function createMemoryStorage(): StorageLike {
  const map = new Map<string, string>();
  return {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => map.set(k, v),
    removeItem: (k) => map.delete(k),
  };
}

describe('history storage', () => {
  it('deduplicates, moves latest to front, and caps max items', () => {
    let list: string[] = [];
    list = addToHistory(list, 'ws://a', 3);
    list = addToHistory(list, 'ws://b', 3);
    list = addToHistory(list, 'ws://c', 3);
    expect(list).toEqual(['ws://c', 'ws://b', 'ws://a']);

    list = addToHistory(list, 'ws://a', 3);
    expect(list).toEqual(['ws://a', 'ws://c', 'ws://b']);

    list = addToHistory(list, 'ws://d', 3);
    expect(list).toEqual(['ws://d', 'ws://a', 'ws://c']);
  });

  it('ignores blank values', () => {
    expect(addToHistory(['ABC123'], '   ', 5)).toEqual(['ABC123']);
  });

  it('loads, saves, clears, and handles malformed JSON', () => {
    const storage = createMemoryStorage();
    expect(loadHistory(storage, 'k')).toEqual([]);

    saveHistory(storage, 'k', ['ABC123', 'XYZ789']);
    expect(loadHistory(storage, 'k')).toEqual(['ABC123', 'XYZ789']);

    clearHistory(storage, 'k');
    expect(loadHistory(storage, 'k')).toEqual([]);

    storage.setItem('k', '{bad-json');
    expect(loadHistory(storage, 'k')).toEqual([]);

    storage.setItem('k', JSON.stringify([123, 'VALID', null]));
    expect(loadHistory(storage, 'k')).toEqual(['VALID']);
  });

  it('loads, saves, sanitizes, and clears display name', () => {
    const storage = createMemoryStorage();
    expect(loadDisplayName(storage)).toBe('');

    saveDisplayName(storage, '  Alice  ');
    expect(loadDisplayName(storage)).toBe('Alice');

    saveDisplayName(storage, '   ');
    expect(loadDisplayName(storage)).toBe('');
  });

  it('resolves the initial signaling url without stale defaults shadowing the shipped one', () => {
    // Custom saved server wins over the shipped default.
    expect(resolveInitialSignalingUrl(['wss://meu.example.com'], 'wss://padrao.example.com')).toBe(
      'wss://meu.example.com',
    );
    // Stale localhost default does not shadow a newly shipped default.
    expect(resolveInitialSignalingUrl(['ws://localhost:8787'], 'wss://padrao.example.com')).toBe(
      'wss://padrao.example.com',
    );
    // Any non-default saved URL is treated as user-customized and wins (the
    // history only records URLs the user actually connected with).
    expect(
      resolveInitialSignalingUrl(['wss://antigo.example.com'], 'wss://padrao.example.com'),
    ).toBe('wss://antigo.example.com');
    // No env: fall back to saved, then localhost.
    expect(resolveInitialSignalingUrl(['ws://localhost:8787'], undefined)).toBe(
      'ws://localhost:8787',
    );
    expect(resolveInitialSignalingUrl([], undefined)).toBe('ws://localhost:8787');
    expect(resolveInitialSignalingUrl(['  '], '')).toBe('ws://localhost:8787');
  });
});
