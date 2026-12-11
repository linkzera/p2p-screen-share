import type { StartAudioCaptureOptions } from '../../../main/audio/types';

export interface PcmAudioStreamHandle {
  track: MediaStreamTrack;
  stop: () => Promise<void>;
}

/**
 * Starts PCM capture in the Electron main process and bridges it into a WebRTC-ready
 * MediaStreamTrack via AudioContext + AudioWorkletNode.
 */
export async function startPcmAudioStream(
  options: StartAudioCaptureOptions,
  onError?: (message: string) => void,
): Promise<PcmAudioStreamHandle> {
  const audioCtx = new AudioContext({ sampleRate: 48000 });
  await audioCtx.audioWorklet.addModule('./pcm-processor.js');

  const workletNode = new AudioWorkletNode(audioCtx, 'pcm-ring-buffer-processor', {
    numberOfInputs: 0,
    numberOfOutputs: 1,
    outputChannelCount: [2],
  });

  const destination = audioCtx.createMediaStreamDestination();
  workletNode.connect(destination);

  let remainder = new Uint8Array(0);

  const unsubscribeChunk = window.electronAPI.onAudioPcmChunk((chunk) => {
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

  try {
    await window.electronAPI.startAudioCapture(options);
    if (audioCtx.state === 'suspended') {
      await audioCtx.resume();
    }
  } catch (err) {
    unsubscribeChunk();
    unsubscribeError();
    workletNode.disconnect();
    await audioCtx.close();
    throw err;
  }

  const track = destination.stream.getAudioTracks()[0];
  if (!track) {
    throw new Error('Falha ao criar MediaStreamTrack de áudio.');
  }

  let stopped = false;
  return {
    track,
    stop: async () => {
      if (stopped) return;
      stopped = true;
      unsubscribeChunk();
      unsubscribeError();
      try {
        await window.electronAPI.stopAudioCapture();
      } finally {
        track.stop();
        workletNode.disconnect();
        await audioCtx.close();
      }
    },
  };
}
