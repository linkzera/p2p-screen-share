export const DEFAULT_PCM_TARGET_BYTES = 30720; // 80 ms @ 48 kHz stereo float32 (3840 frames * 8 bytes)
export const DEFAULT_PCM_FLUSH_MS = 80;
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
  const floats = new Float32Array(buffer.buffer, buffer.byteOffset, sampleCount);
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

  // Two alternating pools: emitted batches are zero-copy subarrays, and the
  // other pool absorbs new audio while the previous batch is being sent.
  private readonly pools: Buffer[];
  private activePoolIndex = 0;
  private writeOffset = 0;
  private flushTimer: NodeJS.Timeout | null = null;
  private consecutiveSilentBatches = 0;
  private disposed = false;

  constructor(options: PcmChunkBatcherOptions) {
    this.targetBytes = options.targetBytes ?? DEFAULT_PCM_TARGET_BYTES;
    this.flushMs = options.flushMs ?? DEFAULT_PCM_FLUSH_MS;
    this.silenceThreshold = options.silenceThreshold ?? DEFAULT_SILENCE_THRESHOLD;
    const maxSilent = options.maxSilentBatches ?? DEFAULT_MAX_SILENT_BATCHES;
    this.maxSilentBatches = maxSilent;
    this.onBatch = options.onBatch;
    this.pools = [Buffer.allocUnsafe(this.targetBytes), Buffer.allocUnsafe(this.targetBytes)];
  }

  push(chunk: Buffer): void {
    if (this.disposed || chunk.length === 0) return;

    let srcOffset = 0;
    while (srcOffset < chunk.length) {
      const pool = this.pools[this.activePoolIndex]!;
      const space = pool.length - this.writeOffset;
      const toCopy = Math.min(space, chunk.length - srcOffset);
      chunk.copy(pool, this.writeOffset, srcOffset, srcOffset + toCopy);
      this.writeOffset += toCopy;
      srcOffset += toCopy;
      if (this.writeOffset >= this.targetBytes) {
        this.flushAligned(this.targetBytes);
      }
    }

    if (this.writeOffset >= 8 && !this.flushTimer) {
      this.flushTimer = setTimeout(() => {
        this.flushTimer = null;
        this.flushAllAligned();
      }, this.flushMs);
    } else if (this.writeOffset < 8 && this.flushTimer) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }
  }

  private flushAllAligned(): void {
    const alignedBytes = this.writeOffset - (this.writeOffset % 8);
    if (alignedBytes <= 0) return;
    this.flushAligned(alignedBytes);
  }

  private flushAligned(bytesToEmit: number): void {
    const usableBytes = bytesToEmit - (bytesToEmit % 8);
    if (usableBytes <= 0 || this.writeOffset < usableBytes) return;

    const pool = this.pools[this.activePoolIndex]!;
    const batch = pool.subarray(0, usableBytes);
    const remainderLen = this.writeOffset - usableBytes;
    const nextIndex = 1 - this.activePoolIndex;
    const nextPool = this.pools[nextIndex]!;
    if (remainderLen > 0) {
      pool.copy(nextPool, 0, usableBytes, usableBytes + remainderLen);
    }
    this.activePoolIndex = nextIndex;
    this.writeOffset = remainderLen;

    if (this.writeOffset < 8 && this.flushTimer) {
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
    this.activePoolIndex = 0;
    this.writeOffset = 0;
    this.consecutiveSilentBatches = 0;
  }

  dispose(): void {
    this.disposed = true;
    this.reset();
  }
}
