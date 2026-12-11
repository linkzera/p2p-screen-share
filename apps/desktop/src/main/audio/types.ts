export type AudioCaptureMode = 'none' | 'system' | 'app';

export interface AppAudioSource {
  index: number;
  appName: string;
  mediaName: string;
  pid: string | null;
  binary: string | null;
}

export interface AudioSourcesInfo {
  platform: NodeJS.Platform;
  supportsSystemAudio: boolean;
  supportsAppIsolation: boolean;
  defaultSinkName: string | null;
  apps: AppAudioSource[];
}

export interface VideoSourceItem {
  id: string;
  name: string;
  kind: 'screen' | 'window';
  thumbnailDataUrl: string;
}

export interface StartAudioCaptureOptions {
  mode: Exclude<AudioCaptureMode, 'none'>;
  appIndex?: number;
}

export interface AudioCaptureAdapter {
  listSources(): Promise<AudioSourcesInfo>;
  startCapture(
    options: StartAudioCaptureOptions,
    onChunk: (pcmChunk: Buffer) => void,
    onError: (err: Error) => void,
  ): Promise<void>;
  stopCapture(): Promise<void>;
}
