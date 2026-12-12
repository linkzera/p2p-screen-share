export type AudioCaptureMode = 'none' | 'system' | 'app';

export type AudioCaptureMethod = 'pcm-ipc' | 'display-media' | 'none';

export interface PrepareDisplayMediaOptions {
  videoSourceId: string;
  captureSystemAudio: boolean;
}

export interface AppAudioSource {
  index: number;
  appName: string;
  mediaName: string;
  pid: string | null;
  binary: string | null;
  hwnds?: string[];
}

export interface AudioSourcesInfo {
  platform: NodeJS.Platform;
  captureMethod: AudioCaptureMethod;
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
  iconDataUrl?: string;
}

export interface StartAudioCaptureOptions {
  mode: Exclude<AudioCaptureMode, 'none'>;
  appIndex?: number;
  appName?: string;
  binary?: string | null;
  pid?: string | null;
  videoSourceId?: string;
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
