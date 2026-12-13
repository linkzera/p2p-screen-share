// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { UpdateStatus } from '../../../main/updater';
import { useUpdateStatus } from './useUpdateStatus';

describe('useUpdateStatus', () => {
  afterEach(() => {
    cleanup();
    Reflect.deleteProperty(window, 'electronAPI');
  });

  it('keeps a pushed update notice if the initial status snapshot resolves later', async () => {
    let updateListener: ((status: UpdateStatus) => void) | undefined;
    let resolveSnapshot!: (status: UpdateStatus) => void;
    const snapshot = new Promise<UpdateStatus>((resolve) => {
      resolveSnapshot = resolve;
    });

    Object.defineProperty(window, 'electronAPI', {
      configurable: true,
      value: {
        onUpdateStatus: vi.fn((listener: (status: UpdateStatus) => void) => {
          updateListener = listener;
          return vi.fn();
        }),
        getUpdateStatus: vi.fn(() => snapshot),
        getAppVersion: vi.fn(async () => '1.0.0'),
      },
    });

    const { result } = renderHook(() => useUpdateStatus());

    act(() => {
      updateListener?.({ state: 'available', version: '1.2.0' });
    });

    await act(async () => {
      resolveSnapshot({ state: 'idle' });
      await snapshot;
    });

    expect(result.current.updateStatus).toEqual({ state: 'available', version: '1.2.0' });
  });
});
