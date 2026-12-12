import type { PrepareDisplayMediaOptions, StartAudioCaptureOptions } from './audio/types';
import type { LogLevel } from './logger';

const MAX_ID_LENGTH = 256;
const MAX_LABEL_LENGTH = 256;

function assertRecord(value: unknown, label: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError(`${label}: payload inválido.`);
  }
  return value as Record<string, unknown>;
}

function optionalBoundedString(
  value: unknown,
  label: string,
  maxLength: number,
  allowNull = false,
): string | undefined | null {
  if (value === undefined) return undefined;
  if (value === null && allowNull) return null;
  if (typeof value !== 'string' || value.length > maxLength) {
    throw new TypeError(`${label}: valor inválido.`);
  }
  return value;
}

export function validatePrepareDisplayMediaOptions(input: unknown): PrepareDisplayMediaOptions {
  const record = assertRecord(input, 'capture:prepare-display-media');
  const { videoSourceId } = record;
  if (
    typeof videoSourceId !== 'string' ||
    videoSourceId.trim().length === 0 ||
    videoSourceId.length > MAX_ID_LENGTH
  ) {
    throw new TypeError('capture:prepare-display-media: videoSourceId inválido.');
  }
  if (record.captureSystemAudio !== undefined && typeof record.captureSystemAudio !== 'boolean') {
    throw new TypeError('capture:prepare-display-media: captureSystemAudio inválido.');
  }
  return {
    videoSourceId: videoSourceId.trim(),
    captureSystemAudio: Boolean(record.captureSystemAudio),
  };
}

export function validateStartAudioCaptureOptions(input: unknown): StartAudioCaptureOptions {
  const record = assertRecord(input, 'audio:start');
  const { mode } = record;
  if (mode !== 'system' && mode !== 'app') {
    throw new TypeError('audio:start: mode inválido.');
  }

  let appIndex: number | undefined;
  if (record.appIndex !== undefined) {
    if (
      typeof record.appIndex !== 'number' ||
      !Number.isInteger(record.appIndex) ||
      record.appIndex < 0
    ) {
      throw new TypeError('audio:start: appIndex inválido.');
    }
    appIndex = record.appIndex;
  }

  const appName = optionalBoundedString(record.appName, 'audio:start appName', MAX_LABEL_LENGTH);
  const binary = optionalBoundedString(record.binary, 'audio:start binary', MAX_LABEL_LENGTH, true);
  const pid = optionalBoundedString(record.pid, 'audio:start pid', 32, true);
  const videoSourceId = optionalBoundedString(
    record.videoSourceId,
    'audio:start videoSourceId',
    MAX_ID_LENGTH,
  );
  if (pid !== undefined && pid !== null && !/^\d+$/.test(pid)) {
    throw new TypeError('audio:start: pid inválido.');
  }

  return {
    mode,
    ...(appIndex !== undefined ? { appIndex } : {}),
    ...(typeof appName === 'string' ? { appName } : {}),
    ...(binary !== undefined ? { binary } : {}),
    ...(pid !== undefined ? { pid } : {}),
    ...(typeof videoSourceId === 'string' ? { videoSourceId } : {}),
  };
}

export function validateBackgroundThrottling(input: unknown): boolean {
  if (typeof input !== 'boolean') {
    throw new TypeError('app:set-background-throttling: valor inválido.');
  }
  return input;
}

export interface ValidatedLogPayload {
  level: LogLevel;
  scope: string;
  message: string;
}

const LOG_LEVELS = new Set<string>(['info', 'warn', 'error']);

export function validateLogPayload(input: unknown): ValidatedLogPayload {
  const record = assertRecord(input, 'app:log');
  const { level, scope, message } = record;
  if (typeof level !== 'string' || !LOG_LEVELS.has(level)) {
    throw new TypeError('app:log: level inválido.');
  }
  if (typeof scope !== 'string' || scope.length === 0 || scope.length > 64) {
    throw new TypeError('app:log: scope inválido.');
  }
  if (typeof message !== 'string' || message.length === 0 || message.length > 4000) {
    throw new TypeError('app:log: message inválido.');
  }
  return { level: level as LogLevel, scope, message };
}

/**
 * Fail-closed sender check: trusted only when an expected webContents is
 * bound and the IPC sender is exactly that object.
 */
export function isTrustedSender(sender: unknown, expected: unknown): boolean {
  if (expected === null || expected === undefined) return false;
  return sender === expected;
}
