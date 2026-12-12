import type { AudioSourcesInfo } from '../../../main/audio/types';

/**
 * Matches a selected window against active audio sources:
 * 1) Exact HWND match from `window:<HWND>:0` when provided by Windows WASAPI.
 * 2) Title match against `appName` or `binary`.
 * Returns `undefined` when no stream matches so we never silently pick an unrelated app.
 */
export function findMatchingAppIndex(
  windowTitle: string,
  audioInfo: AudioSourcesInfo | null,
  windowSourceId?: string,
): number | undefined {
  if (!audioInfo || audioInfo.apps.length === 0) return undefined;

  if (windowSourceId) {
    const hwndMatch = /^window:(\d+):/.exec(windowSourceId.trim());
    if (hwndMatch) {
      const targetHwnd = hwndMatch[1]!;
      const byHwnd = audioInfo.apps.find((app) => app.hwnds?.includes(targetHwnd));
      if (byHwnd) return byHwnd.index;
    }
  }

  const normalizedTitle = windowTitle.toLowerCase();
  const match = audioInfo.apps.find((app) => {
    const appName = app.appName.toLowerCase();
    const binary = app.binary?.toLowerCase().replace(/\.exe$/, '') ?? '';
    return (
      (appName.length > 2 && normalizedTitle.includes(appName)) ||
      (binary.length > 2 && normalizedTitle.includes(binary))
    );
  });
  return match?.index;
}
