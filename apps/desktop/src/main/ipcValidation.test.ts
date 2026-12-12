import { describe, expect, it } from 'vitest';
import {
  isTrustedSender,
  validateBackgroundThrottling,
  validateLogPayload,
  validatePrepareDisplayMediaOptions,
  validateStartAudioCaptureOptions,
} from './ipcValidation';

describe('ipcValidation', () => {
  it('validates prepare-display-media options', () => {
    expect(
      validatePrepareDisplayMediaOptions({ videoSourceId: ' screen:1 ', captureSystemAudio: true }),
    ).toEqual({ videoSourceId: 'screen:1', captureSystemAudio: true });
    expect(validatePrepareDisplayMediaOptions({ videoSourceId: 'window:1' })).toEqual({
      videoSourceId: 'window:1',
      captureSystemAudio: false,
    });
    expect(() => validatePrepareDisplayMediaOptions(null)).toThrow(TypeError);
    expect(() => validatePrepareDisplayMediaOptions({ videoSourceId: '' })).toThrow(TypeError);
    expect(() =>
      validatePrepareDisplayMediaOptions({ videoSourceId: 'x', captureSystemAudio: 'yes' }),
    ).toThrow(TypeError);
  });

  it('validates audio start options and rejects bad shapes', () => {
    expect(
      validateStartAudioCaptureOptions({ mode: 'app', appIndex: 3, pid: '42', binary: null }),
    ).toEqual({ mode: 'app', appIndex: 3, pid: '42', binary: null });
    expect(validateStartAudioCaptureOptions({ mode: 'system' })).toEqual({ mode: 'system' });
    expect(() => validateStartAudioCaptureOptions({ mode: 'none' })).toThrow(TypeError);
    expect(() => validateStartAudioCaptureOptions({ mode: 'app', appIndex: -1 })).toThrow(
      TypeError,
    );
    expect(() => validateStartAudioCaptureOptions({ mode: 'app', pid: 'abc' })).toThrow(TypeError);
    expect(() => validateStartAudioCaptureOptions('system')).toThrow(TypeError);
  });

  it('validates background throttling and log payloads', () => {
    expect(validateBackgroundThrottling(true)).toBe(true);
    expect(() => validateBackgroundThrottling('true')).toThrow(TypeError);
    expect(validateLogPayload({ level: 'warn', scope: 'audio', message: 'falhou' })).toEqual({
      level: 'warn',
      scope: 'audio',
      message: 'falhou',
    });
    expect(() => validateLogPayload({ level: 'debug', scope: 'a', message: 'b' })).toThrow(
      TypeError,
    );
    expect(() => validateLogPayload({ level: 'info', scope: '', message: 'b' })).toThrow(TypeError);
  });

  it('checks sender identity fail-closed', () => {
    const sender = {};
    const other = {};
    expect(isTrustedSender(sender, sender)).toBe(true);
    expect(isTrustedSender(sender, other)).toBe(false);
    expect(isTrustedSender(sender, null)).toBe(false);
    expect(isTrustedSender(sender, undefined)).toBe(false);
    expect(isTrustedSender(undefined, sender)).toBe(false);
  });
});
