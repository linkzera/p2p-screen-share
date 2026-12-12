import { describe, expect, it, vi } from 'vitest';
import { CaptureWatchdog } from './captureWatchdog';

describe('CaptureWatchdog', () => {
  it('fires onStall once after the stall window and re-arms on touch', () => {
    let now = 1_000;
    const onStall = vi.fn();
    const watchdog = new CaptureWatchdog({ stallMs: 10_000, now: () => now, onStall });

    watchdog.check(now + 9_999);
    expect(onStall).not.toHaveBeenCalled();

    watchdog.check(now + 10_000);
    expect(onStall).toHaveBeenCalledTimes(1);
    // The handler receives the watchdog itself so it can re-arm via touch().
    expect(onStall).toHaveBeenCalledWith(watchdog);

    // Still stalled: no repeated firing until activity resumes.
    watchdog.check(now + 50_000);
    expect(onStall).toHaveBeenCalledTimes(1);

    now += 50_000;
    watchdog.touch();
    watchdog.check(now + 10_000);
    expect(onStall).toHaveBeenCalledTimes(2);
  });

  it('start/stop manage the interval timer idempotently', () => {
    vi.useFakeTimers();
    try {
      const onStall = vi.fn();
      const watchdog = new CaptureWatchdog({ stallMs: 1000, intervalMs: 500, onStall });
      watchdog.start();
      watchdog.start();
      vi.advanceTimersByTime(1600);
      expect(onStall).toHaveBeenCalledTimes(1);
      watchdog.stop();
      watchdog.stop();
      vi.advanceTimersByTime(5000);
      expect(onStall).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });
});
