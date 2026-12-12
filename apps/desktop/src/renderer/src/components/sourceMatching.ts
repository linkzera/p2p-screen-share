import type { AudioSourcesInfo } from '../../../main/audio/types';

/**
 * Matches a window title against active PipeWire/PulseAudio sink-inputs.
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
    const binary = app.binary?.toLowerCase() ?? '';
    return (
      (appName.length > 2 && normalizedTitle.includes(appName)) ||
      (binary.length > 2 && normalizedTitle.includes(binary))
    );
  });
  return match?.index;
}
