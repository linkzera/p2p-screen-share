import type { AppAudioSource } from './types';

interface RawPactlSinkInput {
  index?: unknown;
  properties?: Record<string, unknown>;
}

function asString(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value.trim() : null;
}

/**
 * Parses `pactl --format=json list sink-inputs` output into normalized AppAudioSource items.
 * Returns an empty array if JSON is malformed or not an array.
 */
export function parsePactlSinkInputs(jsonText: string): AppAudioSource[] {
  let parsed: unknown;
  try {
    parsed = JSON.parse(jsonText);
  } catch {
    return [];
  }

  if (!Array.isArray(parsed)) {
    return [];
  }

  const results: AppAudioSource[] = [];

  for (const item of parsed) {
    if (!item || typeof item !== 'object') continue;
    const raw = item as RawPactlSinkInput;
    if (typeof raw.index !== 'number' || !Number.isInteger(raw.index) || raw.index < 0) {
      continue;
    }

    const props = raw.properties && typeof raw.properties === 'object' ? raw.properties : {};
    const appName =
      asString(props['application.name']) ??
      asString(props['application.process.binary']) ??
      `Stream #${raw.index}`;
    const mediaName = asString(props['media.name']) ?? '';
    const pid = asString(props['application.process.id']);
    const binary = asString(props['application.process.binary']);

    results.push({
      index: raw.index,
      appName,
      mediaName,
      pid,
      binary,
    });
  }

  return results;
}
