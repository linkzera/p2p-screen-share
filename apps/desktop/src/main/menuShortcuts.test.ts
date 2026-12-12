import { describe, expect, it } from 'vitest';
import { menuShortcutAction, type MenuShortcutInput } from './menuShortcuts';

function input(overrides: Partial<MenuShortcutInput>): MenuShortcutInput {
  return {
    type: 'keyDown',
    key: '',
    meta: false,
    control: false,
    shift: false,
    alt: false,
    ...overrides,
  };
}

describe('menuShortcutAction', () => {
  it.each([
    [{ key: 'c', meta: true }, 'copy'],
    [{ key: 'c', control: true }, 'copy'],
    [{ key: 'X', control: true }, 'cut'],
    [{ key: 'v', meta: true }, 'paste'],
    [{ key: 'a', control: true }, 'selectAll'],
    [{ key: 'z', meta: true }, 'undo'],
    [{ key: 'z', control: true, shift: true }, 'redo'],
    [{ key: 'Z', meta: true, shift: true }, 'redo'],
    [{ key: 'y', control: true }, 'redo'],
    [{ key: 'q', meta: true }, 'quit'],
  ] as const)('maps %o to %s', (overrides, action) => {
    expect(menuShortcutAction(input(overrides))).toBe(action);
  });

  it('does not map plain keys, keyUp, Alt combos, Ctrl+Q or Cmd+Y', () => {
    expect(menuShortcutAction(input({ key: 'c' }))).toBeNull();
    expect(menuShortcutAction(input({ key: 'c', control: true, type: 'keyUp' }))).toBeNull();
    expect(menuShortcutAction(input({ key: 'c', control: true, alt: true }))).toBeNull();
    expect(menuShortcutAction(input({ key: 'q', control: true }))).toBeNull();
    expect(menuShortcutAction(input({ key: 'y', meta: true }))).toBeNull();
    expect(menuShortcutAction(input({ key: 'r', control: true }))).toBeNull();
  });
});
