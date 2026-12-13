import { FallbackAudioAdapter } from './fallbackAdapter';
import { LinuxPipeWireAudioAdapter } from './linuxPipeWireAdapter';
import type { AudioCaptureAdapter } from './types';

export function createAudioCaptureAdapter(): AudioCaptureAdapter {
  if (process.platform === 'linux') {
    return new LinuxPipeWireAudioAdapter();
  }
  return new FallbackAudioAdapter();
}
