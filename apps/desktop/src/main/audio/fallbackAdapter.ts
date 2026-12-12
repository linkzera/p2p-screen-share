import type {
  AudioCaptureAdapter,
  AudioSourcesInfo,
  StartAudioCaptureOptions,
} from './types';

export class FallbackAudioAdapter implements AudioCaptureAdapter {
  async listSources(): Promise<AudioSourcesInfo> {
    return {
      platform: process.platform,
      captureMethod: process.platform === 'win32' ? 'display-media' : 'none',
      supportsSystemAudio: process.platform === 'win32',
      supportsAppIsolation: false,
      defaultSinkName: null,
      apps: [],
    };
  }

  async startCapture(
    _options: StartAudioCaptureOptions,
    _onChunk: (pcmChunk: Buffer) => void,
    _onError: (err: Error) => void,
  ): Promise<void> {
    throw new Error('Captura PCM via IPC não é suportada nesta plataforma; use getDisplayMedia.');
  }

  async stopCapture(): Promise<void> {
    // No external process to stop.
  }
}
