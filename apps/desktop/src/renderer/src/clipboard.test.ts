import { afterEach, describe, expect, it, vi } from 'vitest';
import { copyTextToClipboard } from './clipboard';

describe('copyTextToClipboard', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('uses the async clipboard API when available', async () => {
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    await expect(copyTextToClipboard('SALA1')).resolves.toBe(true);
    expect(writeText).toHaveBeenCalledWith('SALA1');
  });

  it('returns false instead of throwing when clipboard is unavailable', async () => {
    vi.stubGlobal('navigator', {});
    await expect(copyTextToClipboard('SALA1')).resolves.toBe(false);
  });
});
