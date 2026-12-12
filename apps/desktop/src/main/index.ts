import { app, BrowserWindow, desktopCapturer, ipcMain, session } from 'electron';
import path from 'node:path';
import { createAudioCaptureAdapter } from './audio';
import { PcmChunkBatcher } from './audio/pcmBatcher';
import type {
  PrepareDisplayMediaOptions,
  StartAudioCaptureOptions,
  VideoSourceItem,
} from './audio/types';
import { setupAutoUpdater } from './updater';

if (process.platform === 'linux') {
  app.commandLine.appendSwitch('enable-features', 'WebRTCPipeWireCapturer');
}
app.commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required');

const audioAdapter = createAudioCaptureAdapter();
let mainWindow: BrowserWindow | null = null;
let pendingDisplayMedia: PrepareDisplayMediaOptions | null = null;
let activePcmBatcher: PcmChunkBatcher | null = null;

function createWindow(): BrowserWindow {
  const win = new BrowserWindow({
    width: 1200,
    height: 800,
    minWidth: 920,
    minHeight: 620,
    backgroundColor: '#1e1f22',
    title: 'Salinha P2P — Transmissão de Tela',
    webPreferences: {
      preload: path.join(__dirname, '../preload/index.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      backgroundThrottling: true,
    },
  });

  if (!app.isPackaged) {
    win.loadURL('http://localhost:5173');
  } else {
    win.loadFile(path.join(__dirname, '../../dist/index.html'));
  }

  win.on('closed', () => {
    pendingDisplayMedia = null;
    activePcmBatcher?.dispose();
    activePcmBatcher = null;
    void audioAdapter.stopCapture();
    if (mainWindow === win) {
      mainWindow = null;
    }
  });

  return win;
}

app.whenReady().then(() => {
  session.defaultSession.setDisplayMediaRequestHandler(async (_request, callback) => {
    let answered = false;
    const safeCallback = (streams: Electron.Streams) => {
      if (answered) return;
      answered = true;
      try {
        callback(streams);
      } catch {
        // Request may have already been canceled or timed out.
      }
    };

    const selection = pendingDisplayMedia;
    pendingDisplayMedia = null;

    try {
      const sources = await desktopCapturer.getSources({
        types: ['screen', 'window'],
        thumbnailSize: { width: 0, height: 0 },
        fetchWindowIcons: false,
      });
      const selected = selection
        ? (sources.find((s) => s.id === selection.videoSourceId) ?? sources[0])
        : sources[0];

      if (!selected) {
        safeCallback({});
        return;
      }

      safeCallback({
        video: selected,
        audio: process.platform === 'win32' && selection?.captureSystemAudio ? 'loopback' : undefined,
      });
    } catch {
      safeCallback({});
    }
  });

  ipcMain.handle('capture:prepare-display-media', (_event, options: PrepareDisplayMediaOptions) => {
    pendingDisplayMedia = {
      videoSourceId: options.videoSourceId,
      captureSystemAudio: Boolean(options.captureSystemAudio),
    };
  });

  ipcMain.handle('sources:list-video', async (): Promise<VideoSourceItem[]> => {
    const sources = await desktopCapturer.getSources({
      types: ['screen', 'window'],
      thumbnailSize: { width: 240, height: 135 },
      fetchWindowIcons: false,
    });

    return sources.map((source) => ({
      id: source.id,
      name: source.name,
      kind: source.id.startsWith('screen:') ? 'screen' : 'window',
      thumbnailDataUrl: `data:image/jpeg;base64,${source.thumbnail.toJPEG(70).toString('base64')}`,
    }));
  });

  ipcMain.handle('app:set-background-throttling', (_event, enabled: boolean) => {
    if (mainWindow && !mainWindow.isDestroyed()) {
      mainWindow.webContents.setBackgroundThrottling(Boolean(enabled));
    }
  });

  ipcMain.handle('sources:list-audio', async () => {
    return audioAdapter.listSources();
  });

  ipcMain.handle('audio:start', async (_event, options: StartAudioCaptureOptions) => {
    activePcmBatcher?.dispose();
    activePcmBatcher = new PcmChunkBatcher({
      onBatch: (batch) => {
        if (mainWindow && !mainWindow.isDestroyed()) {
          mainWindow.webContents.send('audio:pcm-chunk', batch);
        }
      },
    });

    await audioAdapter.startCapture(
      options,
      (chunk) => {
        activePcmBatcher?.push(chunk);
      },
      (err) => {
        if (mainWindow && !mainWindow.isDestroyed()) {
          mainWindow.webContents.send('audio:error', err.message);
        }
      },
    );
  });

  ipcMain.handle('audio:stop', async () => {
    activePcmBatcher?.dispose();
    activePcmBatcher = null;
    await audioAdapter.stopCapture();
  });

  setupAutoUpdater(() => mainWindow);
  mainWindow = createWindow();

  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) {
      mainWindow = createWindow();
    }
  });
});

app.on('before-quit', () => {
  activePcmBatcher?.dispose();
  activePcmBatcher = null;
  void audioAdapter.stopCapture();
});

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') {
    app.quit();
  }
});
