import { describe, expect, it } from 'vitest';
import {
  clampPercent,
  formatBytes,
  formatTransferProgress,
  shouldShowUpdateBanner,
} from './updateFormat';

describe('updateFormat', () => {
  it('clamps percent between 0 and 100 and handles non-finite numbers', () => {
    expect(clampPercent(-5)).toBe(0);
    expect(clampPercent(42.6)).toBe(43);
    expect(clampPercent(150)).toBe(100);
    expect(clampPercent(Number.NaN)).toBe(0);
  });

  it('formats byte values across units', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(-10)).toBe('0 B');
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(2048)).toBe('2 KB');
    expect(formatBytes(18.4 * 1024 * 1024)).toBe('18.4 MB');
    expect(formatBytes(1.5 * 1024 * 1024 * 1024)).toBe('1.5 GB');
  });

  it('formats transfer progress with and without speed', () => {
    expect(
      formatTransferProgress({
        state: 'downloading',
        percent: 42,
        transferredBytes: 18.4 * 1024 * 1024,
        totalBytes: 43.8 * 1024 * 1024,
        bytesPerSecond: 2.1 * 1024 * 1024,
      }),
    ).toBe('18.4 MB / 43.8 MB · 2.1 MB/s · faltam ~13s');

    expect(
      formatTransferProgress({
        state: 'downloading',
        percent: 42,
        transferredBytes: 1024,
        totalBytes: 4096,
      }),
    ).toBe('1 KB / 4 KB');

    expect(
      formatTransferProgress({
        state: 'downloading',
        percent: 10,
      }),
    ).toBe('');

    // ETA in minutes for slow downloads; transferred clamped to total.
    expect(
      formatTransferProgress({
        state: 'downloading',
        percent: 50,
        transferredBytes: 50,
        totalBytes: 100,
        bytesPerSecond: 0.4,
      }),
    ).toBe('50 B / 100 B · 0 B/s · faltam ~3 min');
    expect(
      formatTransferProgress({
        state: 'downloading',
        percent: 100,
        transferredBytes: 9999,
        totalBytes: 4096,
        bytesPerSecond: 1024,
      }),
    ).toBe('4 KB / 4 KB · 1 KB/s');
  });

  it('determines banner visibility for automatic and manual states', () => {
    expect(shouldShowUpdateBanner({ state: 'idle' })).toBe(false);
    expect(shouldShowUpdateBanner({ state: 'checking' })).toBe(false);
    expect(shouldShowUpdateBanner({ state: 'checking', manual: true })).toBe(false);
    expect(shouldShowUpdateBanner({ state: 'not-available' })).toBe(false);
    expect(shouldShowUpdateBanner({ state: 'not-available', manual: true })).toBe(true);
    expect(shouldShowUpdateBanner({ state: 'available', version: '0.2.0' })).toBe(true);
    expect(shouldShowUpdateBanner({ state: 'downloading', percent: 50, version: '0.2.0' })).toBe(
      true,
    );
    expect(shouldShowUpdateBanner({ state: 'downloaded', version: '0.2.0' })).toBe(true);
    expect(shouldShowUpdateBanner({ state: 'error', message: 'net err' })).toBe(false);
    expect(shouldShowUpdateBanner({ state: 'error', message: 'net err', manual: true })).toBe(true);
    expect(shouldShowUpdateBanner({ state: 'error', message: 'net err', version: '0.2.0' })).toBe(
      true,
    );
  });
});
