import type {
  AudioCaptureAdapter,
  AudioSourcesInfo,
  StartAudioCaptureOptions,
} from './types';

export class FallbackAudioAdapter implements AudioCaptureAdapter {
  async listSources(): Promise<AudioSourcesInfo> {
    return {
      platform: process.platform,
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
    // On Windows, system loopback audio is captured via Electron's desktopCapturer/displayMedia.
    // Per-app isolation requires platform-specific native modules not enabled in this fallback.
  }

  async stopCapture(): Promise<void> {
    // No external process to stop.
  }
}
