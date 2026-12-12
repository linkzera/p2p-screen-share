export interface CaptureWatchdogOptions {
  stallMs?: number;
  intervalMs?: number;
  /** Receives this watchdog so handlers can re-arm it via `touch()` (e.g. idle-resync instead of terminating). */
  onStall: (watchdog: CaptureWatchdog) => void;
  now?: () => number;
}

export const DEFAULT_STALL_MS = 15_000;
export const DEFAULT_WATCHDOG_INTERVAL_MS = 3_000;

/**
 * Detects a capture child process that stays alive but stops producing PCM
 * chunks. `onStall` fires at most once until the next `touch()`.
 */
export class CaptureWatchdog {
  private readonly stallMs: number;
  private readonly intervalMs: number;
  private readonly onStall: (watchdog: CaptureWatchdog) => void;
  private readonly nowFn: () => number;
  private timer: ReturnType<typeof setInterval> | null = null;
  private lastActivityAt: number;
  private stalled = false;

  constructor(options: CaptureWatchdogOptions) {
    this.stallMs = options.stallMs ?? DEFAULT_STALL_MS;
    this.intervalMs = options.intervalMs ?? DEFAULT_WATCHDOG_INTERVAL_MS;
    this.onStall = options.onStall;
    this.nowFn = options.now ?? Date.now;
    this.lastActivityAt = this.nowFn();
  }

  touch(): void {
    this.lastActivityAt = this.nowFn();
    this.stalled = false;
  }

  start(): void {
    if (this.timer !== null) return;
    this.touch();
    this.timer = setInterval(() => this.check(), this.intervalMs);
    this.timer.unref?.();
  }

  check(now: number = this.nowFn()): void {
    if (this.stalled) return;
    if (now - this.lastActivityAt >= this.stallMs) {
      this.stalled = true;
      this.onStall(this);
    }
  }

  stop(): void {
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }
}

export const MAX_CAPTURE_STDERR_CHARS = 8192;

/** Keeps only the tail of a child process's stderr so a verbose tool cannot grow memory unbounded. */
export function appendBoundedStderr(current: string, chunkText: string): string {
  const combined = current + chunkText;
  return combined.length > MAX_CAPTURE_STDERR_CHARS
    ? combined.slice(-MAX_CAPTURE_STDERR_CHARS)
    : combined;
}
