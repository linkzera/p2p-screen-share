export const DEFAULT_PCM_TARGET_BYTES = 15360; // 40 ms @ 48 kHz stereo float32 (1920 frames * 8 bytes)
export const DEFAULT_PCM_FLUSH_MS = 40;
export const DEFAULT_SILENCE_THRESHOLD = 1e-6;
export const DEFAULT_MAX_SILENT_BATCHES = 5;

export interface PcmChunkBatcherOptions {
  targetBytes?: number;
  flushMs?: number;
  silenceThreshold?: number;
  maxSilentBatches?: number;
  onBatch: (batch: Buffer) => void;
}

function isAlignedBufferSilent(buffer: Buffer, threshold: number): boolean {
  const sampleCount = Math.floor(buffer.length / 4);
  const floats = new Float32Array(
    buffer.buffer,
    buffer.byteOffset,
    sampleCount,
  );
  for (let i = 0; i < floats.length; i++) {
    if (Math.abs(floats[i]!) > threshold) {
      return false;
    }
  }
  return true;
}

/**
 * Coalesces small PCM stdout chunks into fixed-size 8-byte-aligned IPC batches
 * and suppresses prolonged silence to eliminate idle Electron IPC overhead.
 */
export class PcmChunkBatcher {
  private readonly targetBytes: number;
  private readonly flushMs: number;
  private readonly silenceThreshold: number;
  private readonly maxSilentBatches: number;
  private readonly onBatch: (batch: Buffer) => void;

  private pendingChunks: Buffer[] = [];
  private pendingBytes = 0;
  private flushTimer: NodeJS.Timeout | null = null;
  private consecutiveSilentBatches = 0;
  private disposed = false;

  constructor(options: PcmChunkBatcherOptions) {
    this.targetBytes = options.targetBytes ?? DEFAULT_PCM_TARGET_BYTES;
    this.flushMs = options.flushMs ?? DEFAULT_PCM_FLUSH_MS;
    this.silenceThreshold = options.silenceThreshold ?? DEFAULT_SILENCE_THRESHOLD;
    this.maxSilentBatches = options.maxSilentBatches ?? DEFAULT_MAX_SILENT_BATCHES;
    this.onBatch = options.onBatch;
  }

  push(chunk: Buffer): void {
    if (this.disposed || chunk.length === 0) return;

    this.pendingChunks.push(chunk);
    this.pendingBytes += chunk.length;

    while (this.pendingBytes >= this.targetBytes) {
      this.flushAligned(this.targetBytes);
    }

    if (this.pendingBytes >= 8 && !this.flushTimer) {
      this.flushTimer = setTimeout(() => {
        this.flushTimer = null;
        this.flushAllAligned();
      }, this.flushMs);
    } else if (this.pendingBytes < 8 && this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }
  }

  private flushAllAligned(): void {
    const alignedBytes = this.pendingBytes - (this.pendingBytes % 8);
    if (alignedBytes <= 0) return;
    this.flushAligned(alignedBytes);
  }

  private flushAligned(bytesToEmit: number): void {
    const usableBytes = bytesToEmit - (bytesToEmit % 8);
    if (usableBytes <= 0 || this.pendingBytes < usableBytes) return;

    const merged =
      this.pendingChunks.length === 1
        ? this.pendingChunks[0]!
        : Buffer.concat(this.pendingChunks, this.pendingBytes);

    const batch = Buffer.from(merged.subarray(0, usableBytes));
    const remainderLen = merged.length - usableBytes;

    if (remainderLen > 0) {
      this.pendingChunks = [Buffer.from(merged.subarray(usableBytes))];
      this.pendingBytes = remainderLen;
    } else {
      this.pendingChunks = [];
      this.pendingBytes = 0;
    }

    if (this.pendingBytes < 8 && this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }

    if (isAlignedBufferSilent(batch, this.silenceThreshold)) {
      this.consecutiveSilentBatches++;
      if (this.consecutiveSilentBatches > this.maxSilentBatches) {
        return;
      }
    } else {
      this.consecutiveSilentBatches = 0;
    }

    this.onBatch(batch);
  }

  reset(): void {
    if (this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }
    this.pendingChunks = [];
    this.pendingBytes = 0;
    this.consecutiveSilentBatches = 0;
  }

  dispose(): void {
    this.disposed = true;
    this.reset();
  }
}
