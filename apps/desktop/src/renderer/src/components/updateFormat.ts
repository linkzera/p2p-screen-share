import type { UpdateStatus } from '../../../main/updater';

export function clampPercent(percent: number): number {
  if (!Number.isFinite(percent)) return 0;
  return Math.max(0, Math.min(100, Math.round(percent)));
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB'];
  let value = bytes;
  let unitIndex = 0;

  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex++;
  }

  const formatted = unitIndex >= 2 ? value.toFixed(1) : Math.round(value).toString();
  return `${formatted} ${units[unitIndex]}`;
}

export function formatTransferProgress(
  status: Extract<UpdateStatus, { state: 'downloading' }>,
): string {
  const total = status.totalBytes ?? 0;
  const transferred = status.transferredBytes ?? 0;
  if (!Number.isFinite(total) || total <= 0) return '';

  const clampedTransferred = Math.min(Math.max(0, transferred), total);
  const sizePart = `${formatBytes(clampedTransferred)} / ${formatBytes(total)}`;
  const speed = status.bytesPerSecond ?? 0;
  if (Number.isFinite(speed) && speed > 0) {
    const speedPart = ` · ${formatBytes(speed)}/s`;
    const remaining = total - clampedTransferred;
    if (remaining > 0 && Number.isFinite(remaining)) {
      const etaSeconds = Math.ceil(remaining / speed);
      const etaPart =
        etaSeconds > 60
          ? ` · faltam ~${Math.ceil(etaSeconds / 60)} min`
          : ` · faltam ~${etaSeconds}s`;
      return `${sizePart}${speedPart}${etaPart}`;
    }
    return `${sizePart}${speedPart}`;
  }
  return sizePart;
}

export function shouldShowUpdateBanner(status: UpdateStatus): boolean {
  switch (status.state) {
    case 'available':
    case 'downloading':
    case 'downloaded':
      return true;
    case 'checking':
      // The topbar button already shows "Verificando..." — no duplicate banner.
      return false;
    case 'not-available':
      return Boolean(status.manual);
    case 'error':
      return Boolean(status.manual || status.version);
    case 'idle':
      return false;
  }
}
