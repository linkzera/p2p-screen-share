import type { StartAudioCaptureOptions } from '../../../main/audio/types';

export interface PcmAudioStreamHandle {
  track: MediaStreamTrack;
  stop: () => Promise<void>;
}

const PCM_PROCESSOR_CODE = `
class PcmRingBufferProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    // 48kHz stereo * ~0.34s = 16384 frames (power of 2 for bitmask wrapping)
    this.capacityFrames = 16384;
    this.mask = this.capacityFrames - 1;
    this.left = new Float32Array(this.capacityFrames);
    this.right = new Float32Array(this.capacityFrames);
    this.writeIndex = 0;
    this.readIndex = 0;
    this.availableFrames = 0;

    this.port.onmessage = (event) => {
      const interleaved = event.data;
      if (!(interleaved instanceof Float32Array)) return;
      const frameCount = Math.floor(interleaved.length / 2);

      for (let i = 0; i < frameCount; i++) {
        this.left[this.writeIndex] = interleaved[i * 2];
        this.right[this.writeIndex] = interleaved[i * 2 + 1];
        this.writeIndex = (this.writeIndex + 1) & this.mask;

        if (this.availableFrames < this.capacityFrames) {
          this.availableFrames++;
        } else {
          // Drop oldest frame on overflow to keep latency bounded
          this.readIndex = (this.readIndex + 1) & this.mask;
        }
      }
    };
  }

  process(_inputs, outputs) {
    const output = outputs[0];
    if (!output || output.length === 0) return true;

    const outLeft = output[0];
    const outRight = output[1] || output[0];
    const framesNeeded = outLeft.length;

    if (this.availableFrames === 0) {
      outLeft.fill(0);
      if (outRight !== outLeft) {
        outRight.fill(0);
      }
      return true;
    }

    for (let i = 0; i < framesNeeded; i++) {
      if (this.availableFrames > 0) {
        outLeft[i] = this.left[this.readIndex];
        outRight[i] = this.right[this.readIndex];
        this.readIndex = (this.readIndex + 1) & this.mask;
        this.availableFrames--;
      } else {
        outLeft[i] = 0;
        outRight[i] = 0;
      }
    }

    return true;
  }
}

registerProcessor('pcm-ring-buffer-processor', PcmRingBufferProcessor);
`;

/**
 * Starts PCM capture in the Electron main process and bridges it into a WebRTC-ready
 * MediaStreamTrack via AudioContext + AudioWorkletNode.
 */
export async function startPcmAudioStream(
  options: StartAudioCaptureOptions,
  onError?: (message: string) => void,
): Promise<PcmAudioStreamHandle> {
  const audioCtx = new AudioContext({ sampleRate: 48000 });
  const moduleUrl = URL.createObjectURL(
    new Blob([PCM_PROCESSOR_CODE], { type: 'application/javascript' }),
  );
  try {
    await audioCtx.audioWorklet.addModule(moduleUrl);
  } catch (err) {
    await audioCtx.close().catch(() => {});
    throw err;
  } finally {
    URL.revokeObjectURL(moduleUrl);
  }

  const workletNode = new AudioWorkletNode(audioCtx, 'pcm-ring-buffer-processor', {
    numberOfInputs: 0,
    numberOfOutputs: 1,
    outputChannelCount: [2],
  });

  const destination = audioCtx.createMediaStreamDestination();
  workletNode.connect(destination);

  let stopped = false;
  audioCtx.onstatechange = () => {
    if (!stopped && audioCtx.state === 'suspended') {
      void audioCtx.resume().catch(() => {});
    }
  };

  let remainder = new Uint8Array(0);

  const unsubscribeChunk = window.electronAPI.onAudioPcmChunk((chunk) => {
    if (stopped || chunk.byteLength === 0) return;

    // Fast path: 8-byte-aligned chunk with no pending remainder avoids double-copy.
    if (remainder.length === 0 && chunk.byteLength % 8 === 0) {
      if (chunk.byteOffset === 0 && chunk.byteLength === chunk.buffer.byteLength) {
        const floats = new Float32Array(chunk.buffer);
        workletNode.port.postMessage(floats, [floats.buffer]);
      } else {
        const copiedBuffer = chunk.buffer.slice(
          chunk.byteOffset,
          chunk.byteOffset + chunk.byteLength,
        );
        const floats = new Float32Array(copiedBuffer);
        workletNode.port.postMessage(floats, [floats.buffer]);
      }
      return;
    }

    // Ensure byte alignment to 8 bytes (2 channels * 4 bytes per float32)
    let combined: Uint8Array;
    if (remainder.length > 0) {
      combined = new Uint8Array(remainder.length + chunk.length);
      combined.set(remainder, 0);
      combined.set(chunk, remainder.length);
    } else {
      combined = chunk;
    }

    const usableBytes = combined.length - (combined.length % 8);
    if (usableBytes < combined.length) {
      remainder = combined.slice(usableBytes);
    } else {
      remainder = new Uint8Array(0);
    }

    if (usableBytes === 0) return;

    const alignedCopy = combined.slice(0, usableBytes);
    const floats = new Float32Array(alignedCopy.buffer);
    workletNode.port.postMessage(floats, [floats.buffer]);
  });

  const unsubscribeError = window.electronAPI.onAudioError((msg) => {
    onError?.(msg);
  });

  const cleanupAudioGraph = async () => {
    stopped = true;
    audioCtx.onstatechange = null;
    unsubscribeChunk();
    unsubscribeError();
    workletNode.disconnect();
    await audioCtx.close().catch(() => {});
  };

  try {
    await window.electronAPI.startAudioCapture(options);
    if (audioCtx.state === 'suspended') {
      await audioCtx.resume();
    }
  } catch (err) {
    await cleanupAudioGraph();
    throw err;
  }

  const track = destination.stream.getAudioTracks()[0];
  if (!track) {
    await window.electronAPI.stopAudioCapture().catch(() => {});
    await cleanupAudioGraph();
    throw new Error('Falha ao criar MediaStreamTrack de áudio.');
  }

  // Retain strong references to prevent Chromium GC from sweeping active WebAudio nodes.
  const retainedRefs = { audioCtx, workletNode, destination };

  return {
    track,
    stop: async () => {
      if (stopped) return;
      stopped = true;
      audioCtx.onstatechange = null;
      unsubscribeChunk();
      unsubscribeError();
      try {
        await window.electronAPI.stopAudioCapture();
      } finally {
        track.stop();
        retainedRefs.workletNode.disconnect();
        await retainedRefs.audioCtx.close().catch(() => {});
      }
    },
  };
}
