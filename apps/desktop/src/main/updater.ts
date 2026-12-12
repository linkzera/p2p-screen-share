import { app, ipcMain, type BrowserWindow } from 'electron';
import { autoUpdater } from 'electron-updater';

export type UpdateStatus =
  | { state: 'idle' }
  | { state: 'checking' }
  | { state: 'available'; version: string }
  | { state: 'not-available' }
  | { state: 'downloading'; percent: number }
  | { state: 'downloaded'; version: string }
  | { state: 'error'; message: string };

export function setupAutoUpdater(getWindow: () => BrowserWindow | null): void {
  const sendStatus = (status: UpdateStatus): void => {
    const win = getWindow();
    if (win && !win.isDestroyed()) {
      win.webContents.send('updater:status', status);
    }
  };

  ipcMain.handle('updater:check', async (): Promise<UpdateStatus> => {
    if (!app.isPackaged) {
      return { state: 'not-available' };
    }
    try {
      const result = await autoUpdater.checkForUpdates();
      if (result?.updateInfo?.version) {
        return { state: 'available', version: result.updateInfo.version };
      }
      return { state: 'not-available' };
    } catch (err) {
      return {
        state: 'error',
        message: err instanceof Error ? err.message : 'Erro ao verificar atualizações.',
      };
    }
  });

  ipcMain.handle('updater:install', () => {
    if (app.isPackaged) {
      autoUpdater.quitAndInstall();
    }
  });

  if (!app.isPackaged) {
    return;
  }

  autoUpdater.autoDownload = true;
  autoUpdater.autoInstallOnAppQuit = true;

  autoUpdater.on('checking-for-update', () => {
    sendStatus({ state: 'checking' });
  });

  autoUpdater.on('update-available', (info) => {
    sendStatus({ state: 'available', version: info.version });
  });

  autoUpdater.on('update-not-available', () => {
    sendStatus({ state: 'not-available' });
  });

  autoUpdater.on('download-progress', (progress) => {
    sendStatus({ state: 'downloading', percent: Math.round(progress.percent) });
  });

  autoUpdater.on('update-downloaded', (info) => {
    sendStatus({ state: 'downloaded', version: info.version });
  });

  autoUpdater.on('error', (err) => {
    sendStatus({
      state: 'error',
      message: err instanceof Error ? err.message : 'Erro no auto-updater.',
    });
  });

  setTimeout(() => {
    void autoUpdater.checkForUpdates().catch(() => {
      // Handled by 'error' listener
    });
  }, 3000);
}
