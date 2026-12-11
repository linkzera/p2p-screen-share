import { contextBridge, ipcRenderer } from 'electron';
import type {
  AudioSourcesInfo,
  StartAudioCaptureOptions,
  VideoSourceItem,
} from '../main/audio/types';

export interface ElectronAPI {
  listVideoSources: () => Promise<VideoSourceItem[]>;
  listAudioSources: () => Promise<AudioSourcesInfo>;
  startAudioCapture: (options: StartAudioCaptureOptions) => Promise<void>;
  stopAudioCapture: () => Promise<void>;
  onAudioPcmChunk: (listener: (chunk: Uint8Array) => void) => () => void;
  onAudioError: (listener: (message: string) => void) => () => void;
}

const electronAPI: ElectronAPI = {
  listVideoSources: () => ipcRenderer.invoke('sources:list-video'),
  listAudioSources: () => ipcRenderer.invoke('sources:list-audio'),
  startAudioCapture: (options) => ipcRenderer.invoke('audio:start', options),
  stopAudioCapture: () => ipcRenderer.invoke('audio:stop'),
  onAudioPcmChunk: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, chunk: Uint8Array) => {
      listener(chunk);
    };
    ipcRenderer.on('audio:pcm-chunk', handler);
    return () => {
      ipcRenderer.removeListener('audio:pcm-chunk', handler);
    };
  },
  onAudioError: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, message: string) => {
      listener(message);
    };
    ipcRenderer.on('audio:error', handler);
    return () => {
      ipcRenderer.removeListener('audio:error', handler);
    };
  },
};

contextBridge.exposeInMainWorld('electronAPI', electronAPI);
