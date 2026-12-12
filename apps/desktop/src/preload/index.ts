import { contextBridge, ipcRenderer } from 'electron';
import type {
  AudioSourcesInfo,
  PrepareDisplayMediaOptions,
  StartAudioCaptureOptions,
  VideoSourceItem,
} from '../main/audio/types';
import type { UpdateStatus } from '../main/updater';

export interface RendererLogEntry {
  level: 'info' | 'warn' | 'error';
  scope: string;
  message: string;
}

export interface ElectronAPI {
  listVideoSources: () => Promise<VideoSourceItem[]>;
  listAudioSources: () => Promise<AudioSourcesInfo>;
  prepareDisplayMedia: (options: PrepareDisplayMediaOptions) => Promise<void>;
  startAudioCapture: (options: StartAudioCaptureOptions) => Promise<void>;
  stopAudioCapture: () => Promise<void>;
  onAudioPcmChunk: (listener: (chunk: Uint8Array) => void) => () => void;
  onAudioError: (listener: (message: string) => void) => () => void;
  checkForUpdates: () => Promise<UpdateStatus>;
  getUpdateStatus: () => Promise<UpdateStatus>;
  getAppVersion: () => Promise<string>;
  setBackgroundThrottling: (enabled: boolean) => Promise<void>;
  openReleasesPage: () => Promise<void>;
  installUpdate: () => Promise<void>;
  onUpdateStatus: (listener: (status: UpdateStatus) => void) => () => void;
  log: (entry: RendererLogEntry) => void;
}

const electronAPI: ElectronAPI = {
  listVideoSources: () => ipcRenderer.invoke('sources:list-video'),
  listAudioSources: () => ipcRenderer.invoke('sources:list-audio'),
  prepareDisplayMedia: (options) => ipcRenderer.invoke('capture:prepare-display-media', options),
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
  checkForUpdates: () => ipcRenderer.invoke('updater:check'),
  getUpdateStatus: () => ipcRenderer.invoke('updater:get-status'),
  getAppVersion: () => ipcRenderer.invoke('app:version'),
  setBackgroundThrottling: (enabled) =>
    ipcRenderer.invoke('app:set-background-throttling', enabled),
  openReleasesPage: () => ipcRenderer.invoke('updater:open-releases'),
  installUpdate: () => ipcRenderer.invoke('updater:install'),
  onUpdateStatus: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, status: UpdateStatus) => {
      listener(status);
    };
    ipcRenderer.on('updater:status', handler);
    return () => {
      ipcRenderer.removeListener('updater:status', handler);
    };
  },
  log: (entry) => {
    ipcRenderer.send('app:log', entry);
  },
};

contextBridge.exposeInMainWorld('electronAPI', electronAPI);
