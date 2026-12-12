import { describe, expect, it } from 'vitest';
import {
  addToHistory,
  clearHistory,
  loadDisplayName,
  loadHistory,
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
});
