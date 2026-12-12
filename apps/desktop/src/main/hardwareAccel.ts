export const LINUX_PIPEWIRE_FEATURE = 'WebRTCPipeWireCapturer';

export const LINUX_HW_ACCEL_FEATURES: readonly string[] = [
  LINUX_PIPEWIRE_FEATURE,
  'AcceleratedVideoDecodeLinuxGL',
  'AcceleratedVideoDecodeLinuxZeroCopyGL',
  'AcceleratedVideoEncoder',
  'VaapiIgnoreDriverChecks',
  'VaapiVP8Encoder',
];

export interface CommandLineLike {
  appendSwitch(switchName: string, value?: string): void;
}

/**
 * Returns true when hardware video acceleration is explicitly disabled via
 * `SALINHA_DISABLE_HW_ACCEL=1` or `true`.
 */
export function isHardwareAccelDisabled(env: NodeJS.ProcessEnv = process.env): boolean {
  const raw = env.SALINHA_DISABLE_HW_ACCEL?.trim().toLowerCase();
  return raw === '1' || raw === 'true';
}

/**
 * Configures Electron/Chromium command-line switches for PipeWire screen capture
 * and VA-API hardware video encode/decode on Linux.
 */
export function applyCommandLineSwitches(
  commandLine: CommandLineLike,
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
): void {
  if (platform === 'linux') {
    if (isHardwareAccelDisabled(env)) {
      commandLine.appendSwitch('enable-features', LINUX_PIPEWIRE_FEATURE);
    } else {
      commandLine.appendSwitch('enable-features', LINUX_HW_ACCEL_FEATURES.join(','));
      commandLine.appendSwitch('ignore-gpu-blocklist');
      commandLine.appendSwitch('enable-gpu-rasterization');
      commandLine.appendSwitch('enable-zero-copy');
    }
  }

  commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required');
}
