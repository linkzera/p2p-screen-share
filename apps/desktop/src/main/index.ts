import {
  app,
  BrowserWindow,
  crashReporter,
  desktopCapturer,
  ipcMain,
  session,
  type IpcMainInvokeEvent,
} from 'electron';
import path from 'node:path';
import { createAudioCaptureAdapter } from './audio';
import { PcmChunkBatcher } from './audio/pcmBatcher';
import type { VideoSourceItem } from './audio/types';
import {
  validateBackgroundThrottling,
  validateLogPayload,
  validatePrepareDisplayMediaOptions,
  validateStartAudioCaptureOptions,
} from './ipcValidation';
import { appLogger } from './logger';
import { isAllowedNavigation, resolveDisplayMediaSource } from './navigation';
import { setupAutoUpdater } from './updater';
import { applyCommandLineSwitches } from './hardwareAccel';

applyCommandLineSwitches(app.commandLine, process.platform, process.env);

try {
  crashReporter.start({ uploadToServer: false });
} catch (err) {
  appLogger.warn('main', 'crashReporter indisponível', err instanceof Error ? err.message : err);
}

const DISPLAY_MEDIA_SELECTION_TTL_MS = 30_000;

const audioAdapter = createAudioCaptureAdapter();
let mainWindow: BrowserWindow | null = null;
let pendingDisplayMedia: {
  videoSourceId: string;
  captureSystemAudio: boolean;
  expiresAt: number;
} | null = null;
let activePcmBatcher: PcmChunkBatcher | null = null;

function assertMainSender(event: IpcMainInvokeEvent): void {
  // Fail-closed: without a live main window there is no trusted sender.
  if (!mainWindow || mainWindow.isDestroyed() || event.sender !== mainWindow.webContents) {
    throw new Error('IPC rejeitado: remetente não confiável.');
  }
}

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
      sandbox: true,
      webSecurity: true,
      backgroundThrottling: true,
    },
  });

  win.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
  win.webContents.on('will-navigate', (event, url) => {
    if (!isAllowedNavigation(url, { isPackaged: app.isPackaged })) {
      event.preventDefault();
    }
  });
  win.webContents.on('will-attach-webview', (event) => {
    event.preventDefault();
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
  appLogger.info('main', `iniciado v${app.getVersion()} (${process.platform})`);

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
      // Never silently fall back to another source: if the pre-selected source
      // disappeared (or the selection expired), cancel the capture instead.
      const selected = resolveDisplayMediaSource(sources, selection, {
        now: Date.now(),
        expiresAt: selection?.expiresAt,
      });

      if (!selected) {
        safeCallback({});
        return;
      }

      safeCallback({
        video: selected,
        audio:
          process.platform === 'win32' && selection?.captureSystemAudio ? 'loopback' : undefined,
      });
    } catch {
      safeCallback({});
    }
  });

  ipcMain.handle('capture:prepare-display-media', (event, options: unknown) => {
    assertMainSender(event);
    const validated = validatePrepareDisplayMediaOptions(options);
    pendingDisplayMedia = { ...validated, expiresAt: Date.now() + DISPLAY_MEDIA_SELECTION_TTL_MS };
  });

  ipcMain.handle('sources:list-video', async (event): Promise<VideoSourceItem[]> => {
    assertMainSender(event);
    const sources = await desktopCapturer.getSources({
      types: ['screen', 'window'],
      thumbnailSize: { width: 240, height: 135 },
      fetchWindowIcons: true,
    });

    return sources.map((source) => {
      let iconDataUrl: string | undefined;
      try {
        const icon = source.appIcon;
        if (icon && !icon.isEmpty()) {
          iconDataUrl = icon.resize({ width: 32, height: 32 }).toDataURL();
        }
      } catch {
        iconDataUrl = undefined;
      }
      return {
        id: source.id,
        name: source.name,
        kind: source.id.startsWith('screen:') ? ('screen' as const) : ('window' as const),
        thumbnailDataUrl: `data:image/jpeg;base64,${source.thumbnail.toJPEG(70).toString('base64')}`,
        ...(iconDataUrl ? { iconDataUrl } : {}),
      };
    });
  });

  ipcMain.handle('app:set-background-throttling', (event, enabled: unknown) => {
    assertMainSender(event);
    const validated = validateBackgroundThrottling(enabled);
    if (mainWindow && !mainWindow.isDestroyed()) {
      mainWindow.webContents.setBackgroundThrottling(validated);
    }
  });

  ipcMain.handle('sources:list-audio', async (event) => {
    assertMainSender(event);
    return audioAdapter.listSources();
  });

  ipcMain.handle('audio:start', async (event, options: unknown) => {
    assertMainSender(event);
    const validatedOptions = validateStartAudioCaptureOptions(options);
    activePcmBatcher?.dispose();
    activePcmBatcher = new PcmChunkBatcher({
      onBatch: (batch) => {
        if (mainWindow && !mainWindow.isDestroyed()) {
          mainWindow.webContents.send('audio:pcm-chunk', batch);
        }
      },
    });

    await audioAdapter.startCapture(
      validatedOptions,
      (chunk) => {
        activePcmBatcher?.push(chunk);
      },
      (err) => {
        appLogger.error('audio', err.message);
        if (mainWindow && !mainWindow.isDestroyed()) {
          mainWindow.webContents.send('audio:error', err.message);
        }
      },
    );
  });

  ipcMain.handle('audio:stop', async (event) => {
    assertMainSender(event);
    activePcmBatcher?.dispose();
    activePcmBatcher = null;
    await audioAdapter.stopCapture();
  });

  ipcMain.on('app:log', (event, payload: unknown) => {
    try {
      assertMainSender(event);
      const validated = validateLogPayload(payload);
      appLogger.log(validated.level, validated.scope, validated.message);
    } catch {
      // Malformed or untrusted log payloads are dropped silently.
    }
  });

  setupAutoUpdater(() => mainWindow);
  mainWindow = createWindow();

  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) {
      mainWindow = createWindow();
    }
  });
});

// Route termination signals through app.quit() so before-quit cleanup
// (audio capture stop, log flush) runs instead of an abrupt process kill.
for (const signal of ['SIGTERM', 'SIGINT'] as const) {
  process.on(signal, () => {
    app.quit();
  });
}

app.on('before-quit', () => {
  appLogger.info('main', 'encerrando aplicativo');
  activePcmBatcher?.dispose();
  activePcmBatcher = null;
  void audioAdapter.stopCapture();
});

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') {
    app.quit();
  }
});
