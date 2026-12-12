import type { AudioCaptureMode } from '../../../main/audio/types';
import type { QualityPreset } from '../audio/mediaCapture';
import type { StorageLike } from './history';

export const QUALITY_KEY = 'salinha.prefs.quality';
export const AUDIO_MODE_KEY = 'salinha.prefs.audioMode';
export const LAST_CAPTURE_KEY = 'salinha.prefs.lastCapture';

export interface CapturePreferences {
  quality: QualityPreset;
  audioMode: AudioCaptureMode;
  lastCapture?: LastCapture | null;
}

/** Last confirmed capture selection, used to re-stream in one click. */
export interface LastCapture {
  sourceId: string;
  kind: 'screen' | 'window';
  name: string;
  audioMode: AudioCaptureMode;
  quality: QualityPreset;
  appIndex?: number;
  appName?: string;
  binary?: string | null;
  pid?: string | null;
}

function parseLastCapture(value: unknown): LastCapture | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  const { sourceId, kind, name, audioMode, quality } = record;
  if (
    typeof sourceId !== 'string' ||
    sourceId.length === 0 ||
    sourceId.length > 256 ||
    (kind !== 'screen' && kind !== 'window') ||
    typeof name !== 'string' ||
    name.length > 500 ||
    typeof audioMode !== 'string' ||
    !AUDIO_MODES.has(audioMode) ||
    typeof quality !== 'string' ||
    !QUALITIES.has(quality)
  ) {
    return null;
  }
  const optionalString = (v: unknown): string | null | undefined =>
    v === undefined
      ? undefined
      : v === null
        ? null
        : typeof v === 'string' && v.length <= 500
          ? v
          : null;
  const appName = optionalString(record.appName);
  const binary = optionalString(record.binary);
  const pid = optionalString(record.pid);
  if (appName === null || binary === null || pid === null) return null;
  return {
    sourceId,
    kind,
    name,
    audioMode: audioMode as AudioCaptureMode,
    quality: quality as QualityPreset,
    ...(typeof record.appIndex === 'number' &&
    Number.isInteger(record.appIndex) &&
    record.appIndex >= 0
      ? { appIndex: record.appIndex }
      : {}),
    ...(appName !== undefined ? { appName } : {}),
    ...(binary !== undefined ? { binary } : {}),
    ...(pid !== undefined ? { pid } : {}),
  };
}

export const DEFAULT_CAPTURE_PREFERENCES: CapturePreferences = {
  quality: '720p30',
  audioMode: 'system',
};

const QUALITIES = new Set<string>(['720p15', '720p30', '1080p30', '1080p60']);
const AUDIO_MODES = new Set<string>(['none', 'system', 'app']);

export function loadCapturePreferences(
  storage: StorageLike | null,
  defaults: CapturePreferences = DEFAULT_CAPTURE_PREFERENCES,
): CapturePreferences {
  if (!storage) return defaults;
  try {
    const quality = storage.getItem(QUALITY_KEY);
    const audioMode = storage.getItem(AUDIO_MODE_KEY);
    let lastCapture: LastCapture | null = null;
    try {
      const rawLast = storage.getItem(LAST_CAPTURE_KEY);
      if (rawLast) lastCapture = parseLastCapture(JSON.parse(rawLast));
    } catch {
      lastCapture = null;
    }
    return {
      quality: quality && QUALITIES.has(quality) ? (quality as QualityPreset) : defaults.quality,
      audioMode:
        audioMode && AUDIO_MODES.has(audioMode)
          ? (audioMode as AudioCaptureMode)
          : defaults.audioMode,
      ...(lastCapture ? { lastCapture } : {}),
    };
  } catch {
    return defaults;
  }
}

export function saveCapturePreferences(
  storage: StorageLike | null,
  prefs: CapturePreferences,
): void {
  if (!storage) return;
  try {
    if (QUALITIES.has(prefs.quality)) storage.setItem(QUALITY_KEY, prefs.quality);
    if (AUDIO_MODES.has(prefs.audioMode)) storage.setItem(AUDIO_MODE_KEY, prefs.audioMode);
    if (prefs.lastCapture !== undefined) {
      if (prefs.lastCapture === null) {
        storage.removeItem(LAST_CAPTURE_KEY);
      } else if (parseLastCapture(prefs.lastCapture)) {
        storage.setItem(LAST_CAPTURE_KEY, JSON.stringify(prefs.lastCapture));
      }
    }
  } catch {
    // Ignore storage quota or private mode errors.
  }
}

export function saveLastCapture(storage: StorageLike | null, capture: LastCapture | null): void {
  saveCapturePreferences(storage, {
    quality: capture?.quality ?? DEFAULT_CAPTURE_PREFERENCES.quality,
    audioMode: capture?.audioMode ?? DEFAULT_CAPTURE_PREFERENCES.audioMode,
    lastCapture: capture,
  });
}
