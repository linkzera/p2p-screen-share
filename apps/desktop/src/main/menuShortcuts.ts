export type MenuShortcutAction = 'copy' | 'cut' | 'paste' | 'selectAll' | 'undo' | 'redo' | 'quit';

export interface MenuShortcutInput {
  readonly type: string;
  readonly key: string;
  readonly meta: boolean;
  readonly control: boolean;
  readonly shift: boolean;
  readonly alt: boolean;
}

/**
 * The window has no application menu on any platform (see main/index.ts), so
 * the edit accelerators the default Electron menu used to provide — notably
 * Cmd+C/Cmd+X/Cmd+V on macOS — are mapped here instead.
 */
export function menuShortcutAction(input: MenuShortcutInput): MenuShortcutAction | null {
  if (input.type !== 'keyDown' || input.alt) return null;
  if (!input.meta && !input.control) return null;

  const key = input.key.toLowerCase();
  // Cmd+Q quits on macOS; Ctrl+Q is not a quit shortcut on Windows/Linux.
  if (input.meta && key === 'q') return 'quit';

  switch (key) {
    case 'c':
      return 'copy';
    case 'x':
      return 'cut';
    case 'v':
      return 'paste';
    case 'a':
      return 'selectAll';
    case 'z':
      return input.shift ? 'redo' : 'undo';
    case 'y':
      return input.control && !input.meta ? 'redo' : null;
    default:
      return null;
  }
}
