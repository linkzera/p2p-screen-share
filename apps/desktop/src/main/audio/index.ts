import { FallbackAudioAdapter } from './fallbackAdapter';
import { LinuxPipeWireAudioAdapter } from './linuxPipeWireAdapter';
import { WindowsWasapiAudioAdapter } from './windowsWasapiAdapter';
import type { AudioCaptureAdapter } from './types';

export function createAudioCaptureAdapter(): AudioCaptureAdapter {
  if (process.platform === 'linux') {
    return new LinuxPipeWireAudioAdapter();
  }
  if (process.platform === 'win32') {
    return new WindowsWasapiAudioAdapter();
  }
  return new FallbackAudioAdapter();
}
