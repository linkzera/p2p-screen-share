import { useCallback, useEffect, useRef, useState } from 'react';
import type { UpdateStatus } from '../../../main/updater';
import { logRenderer } from '../log';

export interface UseUpdateStatusResult {
  updateStatus: UpdateStatus;
  appVersion: string;
  installingUpdate: boolean;
  checkForUpdates: () => Promise<void>;
  installUpdate: () => void;
  dismissUpdate: () => void;
}

/**
 * Owns the auto-updater UI state. `onUnmount` (latest ref) runs on unmount so
 * callers can tear down the room session together with the status listener.
 */
export function useUpdateStatus(onUnmount?: () => void): UseUpdateStatusResult {
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus>({ state: 'idle' });
  const [appVersion, setAppVersion] = useState<string>('');
  const [installingUpdate, setInstallingUpdate] = useState<boolean>(false);

  const onUnmountRef = useRef(onUnmount);
  onUnmountRef.current = onUnmount;

  useEffect(() => {
    const unsubscribe = window.electronAPI.onUpdateStatus((status) => {
      setUpdateStatus(status);
    });
    void window.electronAPI
      .getUpdateStatus()
      .then(setUpdateStatus)
      .catch(() => {});
    void window.electronAPI
      .getAppVersion()
      .then(setAppVersion)
      .catch(() => {});
    return () => {
      unsubscribe();
      onUnmountRef.current?.();
    };
  }, []);

  useEffect(() => {
    if (updateStatus.state !== 'not-available' || !updateStatus.manual) return;
    const timer = setTimeout(() => {
      setUpdateStatus((prev) =>
        prev.state === 'not-available' && prev.manual ? { state: 'idle' } : prev,
      );
    }, 5000);
    return () => clearTimeout(timer);
  }, [updateStatus]);

  const checkForUpdates = useCallback(async () => {
    try {
      setUpdateStatus(await window.electronAPI.checkForUpdates());
    } catch (err) {
      logRenderer(
        'warn',
        'updater',
        err instanceof Error ? err.message : 'Falha ao verificar atualizações.',
      );
    }
  }, []);

  const installUpdate = useCallback(() => {
    setInstallingUpdate(true);
    void window.electronAPI.installUpdate().catch(() => {
      setInstallingUpdate(false);
    });
  }, []);

  const dismissUpdate = useCallback(() => {
    setUpdateStatus({ state: 'idle' });
  }, []);

  return {
    updateStatus,
    appVersion,
    installingUpdate,
    checkForUpdates,
    installUpdate,
    dismissUpdate,
  };
}
