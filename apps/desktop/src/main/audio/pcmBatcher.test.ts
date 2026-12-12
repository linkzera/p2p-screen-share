import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PcmChunkBatcher } from './pcmBatcher';

function makeFloat32Chunk(samples: number[]): Buffer {
  const buf = Buffer.allocUnsafe(samples.length * 4);
  for (let i = 0; i < samples.length; i++) {
    buf.writeFloatLE(samples[i]!, i * 4);
  }
  return buf;
}

describe('PcmChunkBatcher', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('coalesces small chunks up to targetBytes and preserves 8-byte alignment', () => {
    const emitted: Buffer[] = [];
    const batcher = new PcmChunkBatcher({
      targetBytes: 32,
      flushMs: 40,
      onBatch: (batch) => emitted.push(batch),
    });

    const full = makeFloat32Chunk([0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]); // 40 bytes
    batcher.push(full.subarray(0, 15)); // not 8-byte aligned
    expect(emitted).toHaveLength(0);

    batcher.push(full.subarray(15, 35)); // total 35 >= 32 -> emits 32 bytes, keeps 3
    expect(emitted).toHaveLength(1);
    expect(emitted[0]!.length).toBe(32);

    batcher.push(full.subarray(35)); // total 8 bytes -> flushed on timer
    expect(emitted).toHaveLength(1);

    vi.advanceTimersByTime(40);
    expect(emitted).toHaveLength(2);
    expect(emitted[1]!.length).toBe(8);
    expect(emitted[1]!.readFloatLE(0)).toBeCloseTo(0.9, 5);
    expect(emitted[1]!.readFloatLE(4)).toBeCloseTo(1.0, 5);
  });

  it('gates prolonged silence after maxSilentBatches and resumes on audio', () => {
    const emitted: Buffer[] = [];
    const batcher = new PcmChunkBatcher({
      targetBytes: 16,
      flushMs: 40,
      maxSilentBatches: 2,
      onBatch: (batch) => emitted.push(batch),
    });

    const silent = makeFloat32Chunk([0, 0, 0, 0]); // 16 bytes
    const loud = makeFloat32Chunk([0.25, -0.25, 0.25, -0.25]); // 16 bytes

    batcher.push(silent);
    batcher.push(silent);
    batcher.push(silent);
    batcher.push(silent);
    expect(emitted).toHaveLength(2);

    batcher.push(loud);
    expect(emitted).toHaveLength(3);

    batcher.push(silent);
    expect(emitted).toHaveLength(4);
  });

  it('cancels pending timers on dispose', () => {
    const emitted: Buffer[] = [];
    const batcher = new PcmChunkBatcher({
      targetBytes: 64,
      flushMs: 40,
      onBatch: (batch) => emitted.push(batch),
    });

    batcher.push(makeFloat32Chunk([0.5, 0.5])); // 8 bytes < 64
    batcher.dispose();
    vi.advanceTimersByTime(100);
    expect(emitted).toHaveLength(0);
  });
});
