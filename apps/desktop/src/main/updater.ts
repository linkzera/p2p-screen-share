import { app, ipcMain, shell, type BrowserWindow, type IpcMainInvokeEvent } from 'electron';
import { isTrustedSender } from './ipcValidation';
import { autoUpdater } from 'electron-updater';

export const RELEASES_URL = 'https://github.com/linkzera/salinha-p2p-releases/releases/latest';
export const UPDATE_CHECK_INTERVAL_MS = 30 * 60 * 1000;

export type UpdateStatus =
  | { state: 'idle' }
  | { state: 'checking'; manual?: boolean }
  | { state: 'available'; version: string }
  | { state: 'not-available'; manual?: boolean }
  | {
      state: 'downloading';
      version?: string;
      percent: number;
      transferredBytes?: number;
      totalBytes?: number;
      bytesPerSecond?: number;
    }
  | { state: 'downloaded'; version: string }
  | { state: 'error'; message: string; version?: string; manual?: boolean };

let initialized = false;

export function setupAutoUpdater(getWindow: () => BrowserWindow | null): void {
  if (initialized) return;
  initialized = true;

  let currentStatus: UpdateStatus = { state: 'idle' };
  let latestAvailableVersion: string | undefined;
  let lastProgressPercent = -1;
  let lastCheckManual = false;
  let initialTimer: ReturnType<typeof setTimeout> | null = null;
  let periodicTimer: ReturnType<typeof setInterval> | null = null;

  const setStatus = (status: UpdateStatus): void => {
    currentStatus = status;
    const win = getWindow();
    if (win && !win.isDestroyed()) {
      if (status.state === 'downloading') {
        win.setProgressBar(Math.max(0, Math.min(1, status.percent / 100)));
      } else {
        win.setProgressBar(-1);
      }
      win.webContents.send('updater:status', status);
    }
  };

  const assertUpdaterSender = (event: IpcMainInvokeEvent): void => {
    const win = getWindow();
    const expected = win && !win.isDestroyed() ? win.webContents : null;
    if (!isTrustedSender(event.sender, expected)) {
      throw new Error('IPC rejeitado: remetente não confiável.');
    }
  };

  ipcMain.handle('app:version', (event) => {
    assertUpdaterSender(event);
    return app.getVersion();
  });

  ipcMain.handle('updater:get-status', (event): UpdateStatus => {
    assertUpdaterSender(event);
    return currentStatus;
  });

  ipcMain.handle('updater:open-releases', async (event) => {
    assertUpdaterSender(event);
    await shell.openExternal(RELEASES_URL);
  });

  ipcMain.handle('updater:check', async (event): Promise<UpdateStatus> => {
    assertUpdaterSender(event);
    lastCheckManual = true;
    if (!app.isPackaged) {
      setStatus({ state: 'not-available', manual: true });
      lastCheckManual = false;
      return currentStatus;
    }
    if (currentStatus.state === 'downloading' || currentStatus.state === 'downloaded') {
      lastCheckManual = false;
      return currentStatus;
    }
    try {
      await autoUpdater.checkForUpdates();
      return currentStatus;
    } catch (err) {
      setStatus({
        state: 'error',
        message: err instanceof Error ? err.message : 'Erro ao verificar atualizações.',
        version: latestAvailableVersion,
        manual: true,
      });
      lastCheckManual = false;
      return currentStatus;
    }
  });

  ipcMain.handle('updater:install', (event) => {
    assertUpdaterSender(event);
    if (!app.isPackaged || currentStatus.state !== 'downloaded') {
      throw new Error('Atualização ainda não está pronta para instalar.');
    }
    const win = getWindow();
    if (win && !win.isDestroyed()) {
      win.setProgressBar(-1);
    }
    autoUpdater.quitAndInstall();
  });

  if (!app.isPackaged) {
    return;
  }

  autoUpdater.autoDownload = true;
  autoUpdater.autoInstallOnAppQuit = true;

  autoUpdater.on('checking-for-update', () => {
    lastProgressPercent = -1;
    setStatus({ state: 'checking', manual: lastCheckManual });
  });

  autoUpdater.on('update-available', (info) => {
    latestAvailableVersion = info.version;
    setStatus({ state: 'available', version: info.version });
  });

  autoUpdater.on('update-not-available', () => {
    latestAvailableVersion = undefined;
    setStatus({ state: 'not-available', manual: lastCheckManual });
    lastCheckManual = false;
  });

  autoUpdater.on('download-progress', (progress) => {
    const percent = Math.max(0, Math.min(100, Math.round(progress.percent)));
    // The renderer displays whole percents; skip floods of identical updates.
    if (percent === lastProgressPercent) return;
    lastProgressPercent = percent;
    setStatus({
      state: 'downloading',
      version: latestAvailableVersion,
      percent,
      transferredBytes: progress.transferred,
      totalBytes: progress.total,
      bytesPerSecond: progress.bytesPerSecond,
    });
  });

  autoUpdater.on('update-downloaded', (info) => {
    latestAvailableVersion = info.version;
    lastCheckManual = false;
    setStatus({ state: 'downloaded', version: info.version });
  });

  autoUpdater.on('error', (err) => {
    setStatus({
      state: 'error',
      message: err instanceof Error ? err.message : 'Erro no auto-updater.',
      version: latestAvailableVersion,
      manual: lastCheckManual,
    });
    lastCheckManual = false;
  });

  const runBackgroundCheck = (): void => {
    if (
      currentStatus.state === 'checking' ||
      currentStatus.state === 'downloading' ||
      currentStatus.state === 'downloaded'
    ) {
      return;
    }
    lastCheckManual = false;
    void autoUpdater.checkForUpdates().catch(() => {
      // Handled by 'error' listener
    });
  };

  initialTimer = setTimeout(runBackgroundCheck, 3000);
  periodicTimer = setInterval(runBackgroundCheck, UPDATE_CHECK_INTERVAL_MS);

  app.on('before-quit', () => {
    if (initialTimer) {
      clearTimeout(initialTimer);
      initialTimer = null;
    }
    if (periodicTimer) {
      clearInterval(periodicTimer);
      periodicTimer = null;
    }
  });
}
