import {
  app,
  BrowserWindow,
  crashReporter,
  desktopCapturer,
  ipcMain,
  Menu,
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
import { menuShortcutAction } from './menuShortcuts';
import { isAllowedNavigation, RENDERER_CSP, resolveDisplayMediaSource } from './navigation';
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
let videoSourcesCache: { expiresAt: number; data: VideoSourceItem[] } | null = null;
let videoSourcesInFlight: Promise<VideoSourceItem[]> | null = null;
let activePcmBatcher: PcmChunkBatcher | null = null;

function withTimeout<T>(promise: Promise<T>, ms: number, label: string): Promise<T> {
  return Promise.race([
    promise,
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error(label)), ms)),
  ]);
}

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
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, '../preload/index.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      webSecurity: true,
      backgroundThrottling: true,
    },
  });

  // No File/Edit/View/Window menu bar on any platform (see the
  // setApplicationMenu(null) call in whenReady). Keep the edit/quit
  // accelerators that menu used to provide working without it.
  win.setMenuBarVisibility(false);
  win.webContents.on('before-input-event', (event, input) => {
    const action = menuShortcutAction(input);
    if (!action) return;
    event.preventDefault();
    switch (action) {
      case 'quit':
        app.quit();
        break;
      case 'copy':
        win.webContents.copy();
        break;
      case 'cut':
        win.webContents.cut();
        break;
      case 'paste':
        win.webContents.paste();
        break;
      case 'selectAll':
        win.webContents.selectAll();
        break;
      case 'undo':
        win.webContents.undo();
        break;
      case 'redo':
        win.webContents.redo();
        break;
    }
  });

  win.webContents.session.webRequest.onHeadersReceived((details, callback) => {
    callback({
      responseHeaders: {
        ...details.responseHeaders,
        'Content-Security-Policy': [RENDERER_CSP],
      },
    });
  });

  win.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
  win.webContents.on('will-navigate', (event, url) => {
    if (!isAllowedNavigation(url, { isPackaged: app.isPackaged, appPath: app.getAppPath() })) {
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
  // Remove the default File/Edit/View/Window menu bar on every platform
  // (in-window on Windows/Linux, system menu bar on macOS).
  Menu.setApplicationMenu(null);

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
      const sources = await withTimeout(
        desktopCapturer.getSources({
          types: ['screen', 'window'],
          thumbnailSize: { width: 0, height: 0 },
          fetchWindowIcons: false,
        }),
        10_000,
        'desktopCapturer timeout',
      );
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
    if (videoSourcesCache && videoSourcesCache.expiresAt > Date.now()) {
      return videoSourcesCache.data;
    }
    if (videoSourcesInFlight) return videoSourcesInFlight;

    const fetchPromise = (async (): Promise<VideoSourceItem[]> => {
      // Window-icon fetching can hang on some Wayland/portal setups; fall back
      // to sources without icons, then surface a timeout error to the picker
      // instead of loading forever.
      let sources: Awaited<ReturnType<typeof desktopCapturer.getSources>>;
      try {
        sources = await withTimeout(
          desktopCapturer.getSources({
            types: ['screen', 'window'],
            thumbnailSize: { width: 192, height: 108 },
            fetchWindowIcons: true,
          }),
          6_000,
          'desktopCapturer icons timeout',
        );
      } catch {
        sources = await withTimeout(
          desktopCapturer.getSources({
            types: ['screen', 'window'],
            thumbnailSize: { width: 192, height: 108 },
            fetchWindowIcons: false,
          }),
          10_000,
          'desktopCapturer timeout',
        );
      }

      const result: VideoSourceItem[] = [];
      for (let i = 0; i < sources.length; i++) {
        const source = sources[i]!;
        let iconDataUrl: string | undefined;
        try {
          const icon = source.appIcon;
          if (icon && !icon.isEmpty()) {
            iconDataUrl = icon.resize({ width: 32, height: 32 }).toDataURL();
          }
        } catch {
          iconDataUrl = undefined;
        }
        result.push({
          id: source.id,
          name: source.name,
          kind: source.id.startsWith('screen:') ? ('screen' as const) : ('window' as const),
          thumbnailDataUrl: `data:image/jpeg;base64,${source.thumbnail.toJPEG(55).toString('base64')}`,
          ...(iconDataUrl ? { iconDataUrl } : {}),
        });
        // Yield periodically so encode work does not block the main loop at once.
        if (i % 8 === 7) {
          await new Promise((resolve) => setImmediate(resolve));
        }
      }
      videoSourcesCache = { expiresAt: Date.now() + 2_000, data: result };
      return result;
    })();

    videoSourcesInFlight = fetchPromise;
    try {
      return await fetchPromise;
    } finally {
      if (videoSourcesInFlight === fetchPromise) {
        videoSourcesInFlight = null;
      }
    }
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
