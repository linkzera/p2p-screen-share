import { describe, expect, it } from 'vitest';
import {
  LINUX_HW_ACCEL_FEATURES,
  LINUX_PIPEWIRE_FEATURE,
  applyCommandLineSwitches,
  isHardwareAccelDisabled,
  type CommandLineLike,
} from './hardwareAccel';

function createMockCommandLine(): {
  commandLine: CommandLineLike;
  calls: Array<[string, string?]>;
} {
  const calls: Array<[string, string?]> = [];
  return {
    commandLine: {
      appendSwitch(switchName: string, value?: string) {
        calls.push(value === undefined ? [switchName] : [switchName, value]);
      },
    },
    calls,
  };
}

describe('hardwareAccel', () => {
  it('enables VA-API and PipeWire features on Linux by default', () => {
    const { commandLine, calls } = createMockCommandLine();

    applyCommandLineSwitches(commandLine, 'linux', {});

    expect(calls).toEqual([
      ['enable-features', LINUX_HW_ACCEL_FEATURES.join(',')],
      ['ignore-gpu-blocklist'],
      ['enable-gpu-rasterization'],
      ['enable-zero-copy'],
      ['autoplay-policy', 'no-user-gesture-required'],
    ]);
  });

  it('disables Linux GPU/VA-API switches when SALINHA_DISABLE_HW_ACCEL is 1 or true', () => {
    expect(isHardwareAccelDisabled({ SALINHA_DISABLE_HW_ACCEL: '1' })).toBe(true);
    expect(isHardwareAccelDisabled({ SALINHA_DISABLE_HW_ACCEL: ' TRUE ' })).toBe(true);
    expect(isHardwareAccelDisabled({ SALINHA_DISABLE_HW_ACCEL: '0' })).toBe(false);
    expect(isHardwareAccelDisabled({})).toBe(false);

    for (const value of ['1', 'true']) {
      const { commandLine, calls } = createMockCommandLine();
      applyCommandLineSwitches(commandLine, 'linux', { SALINHA_DISABLE_HW_ACCEL: value });

      expect(calls).toEqual([
        ['enable-features', LINUX_PIPEWIRE_FEATURE],
        ['autoplay-policy', 'no-user-gesture-required'],
      ]);
    }
  });

  it.each(['win32', 'darwin'] as const)(
    'does not append Linux VA-API/PipeWire switches on %s',
    (platform) => {
      const { commandLine, calls } = createMockCommandLine();

      applyCommandLineSwitches(commandLine, platform, {});

      expect(calls).toEqual([['autoplay-policy', 'no-user-gesture-required']]);
    },
  );
});
