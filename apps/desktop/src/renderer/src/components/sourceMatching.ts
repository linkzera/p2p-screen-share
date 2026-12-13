import type { AudioSourcesInfo } from '../../../main/audio/types';

/**
 * Matches a selected window against active audio sources by title match
 * against `appName` or `binary`.
 * Returns `undefined` when no stream matches so we never silently pick an unrelated app.
 */
export function findMatchingAppIndex(
  windowTitle: string,
  audioInfo: AudioSourcesInfo | null,
): number | undefined {
  if (!audioInfo || audioInfo.apps.length === 0) return undefined;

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
