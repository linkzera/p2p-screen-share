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

  const sizePart = `${formatBytes(Math.max(0, transferred))} / ${formatBytes(total)}`;
  const speed = status.bytesPerSecond ?? 0;
  if (Number.isFinite(speed) && speed > 0) {
    return `${sizePart} · ${formatBytes(speed)}/s`;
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
    case 'not-available':
      return Boolean(status.manual);
    case 'error':
      return Boolean(status.manual || status.version);
    case 'idle':
      return false;
  }
}
