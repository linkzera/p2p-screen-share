import type { AudioCaptureMode } from '../../../main/audio/types';
import type { QualityPreset } from '../audio/mediaCapture';
import type { StorageLike } from './history';

export const QUALITY_KEY = 'salinha.prefs.quality';
export const AUDIO_MODE_KEY = 'salinha.prefs.audioMode';

export interface CapturePreferences {
  quality: QualityPreset;
  audioMode: AudioCaptureMode;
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
    return {
      quality: quality && QUALITIES.has(quality) ? (quality as QualityPreset) : defaults.quality,
      audioMode:
        audioMode && AUDIO_MODES.has(audioMode)
          ? (audioMode as AudioCaptureMode)
          : defaults.audioMode,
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
  } catch {
    // Ignore storage quota or private mode errors.
  }
}
