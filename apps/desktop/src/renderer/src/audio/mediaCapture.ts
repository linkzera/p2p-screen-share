import type {
  AudioCaptureMethod,
  AudioCaptureMode,
  PrepareDisplayMediaOptions,
  StartAudioCaptureOptions,
  VideoSourceItem,
} from '../../../main/audio/types';
import { startPcmAudioStream, type PcmAudioStreamHandle } from './pcmAudioStream';

export type QualityPreset = '720p15' | '720p30' | '1080p30' | '1080p60';

export interface CaptureSelection {
  videoSource: VideoSourceItem;
  audioMode: AudioCaptureMode;
  captureMethod: AudioCaptureMethod;
  appIndex?: number;
  appName?: string;
  binary?: string | null;
  pid?: string | null;
  quality: QualityPreset;
}

export interface CapturedMediaResult {
  stream: MediaStream;
  audioHandle: PcmAudioStreamHandle | null;
}

export interface CaptureMediaDeps {
  mediaDevices?: Pick<MediaDevices, 'getUserMedia' | 'getDisplayMedia'>;
  electronAPI?: {
    prepareDisplayMedia: (options: PrepareDisplayMediaOptions) => Promise<void>;
  };
  startPcmAudio?: (
    options: StartAudioCaptureOptions,
    onError?: (message: string) => void,
  ) => Promise<PcmAudioStreamHandle>;
  onAudioError?: (message: string) => void;
}

const QUALITY_PRESETS: Record<QualityPreset, { width: number; height: number; fps: number }> = {
  '720p15': { width: 1280, height: 720, fps: 15 },
  '720p30': { width: 1280, height: 720, fps: 30 },
  '1080p30': { width: 1920, height: 1080, fps: 30 },
  '1080p60': { width: 1920, height: 1080, fps: 60 },
};

function applyVideoContentHint(track: MediaStreamTrack | undefined, quality: QualityPreset): void {
  if (!track) return;
  try {
    if ('contentHint' in track) {
      track.contentHint = quality === '1080p60' ? 'motion' : 'detail';
    }
  } catch {
    // Ignore in environments where contentHint is read-only or unsupported.
  }
}

export function getDesktopVideoConstraints(
  sourceId: string,
  quality: QualityPreset,
): MediaTrackConstraints {
  const { width, height, fps } = QUALITY_PRESETS[quality];

  return {
    mandatory: {
      chromeMediaSource: 'desktop',
      chromeMediaSourceId: sourceId,
      maxWidth: width,
      maxHeight: height,
      maxFrameRate: fps,
    },
  } as unknown as MediaTrackConstraints;
}

/**
 * Captures the selected video source and pairs it with the platform's audio capture strategy:
 * - Windows (`display-media`): prepares Electron's displayMedia handler with loopback audio and calls `getDisplayMedia`.
 * - Linux (`pcm-ipc`): captures video via `getUserMedia` and audio via PipeWire/PulseAudio PCM IPC.
 * - `none`: video-only capture.
 */
export async function captureMediaStream(
  selection: CaptureSelection,
  deps: CaptureMediaDeps = {},
): Promise<CapturedMediaResult> {
  const mediaDevices = deps.mediaDevices ?? navigator.mediaDevices;
  const electronAPI = deps.electronAPI ?? window.electronAPI;
  const startPcmAudio = deps.startPcmAudio ?? startPcmAudioStream;
  const { onAudioError } = deps;

  if (selection.audioMode === 'system' && selection.captureMethod === 'display-media') {
    await electronAPI.prepareDisplayMedia({
      videoSourceId: selection.videoSource.id,
      captureSystemAudio: true,
    });

    const { width, height, fps } = QUALITY_PRESETS[selection.quality];
    // Constrain upfront so the first frames are not captured/scaled at native
    // resolution (e.g. 4K60) before a post-hoc applyConstraints would settle.
    const stream = await mediaDevices.getDisplayMedia({
      video: {
        width: { max: width },
        height: { max: height },
        frameRate: { max: fps },
      },
      audio: true,
    });

    const videoTrack = stream.getVideoTracks()[0];
    applyVideoContentHint(videoTrack, selection.quality);

    const audioTracks = stream.getAudioTracks();
    if (audioTracks.length === 0) {
      onAudioError?.(
        'Áudio do sistema não foi capturado pelo Windows (nenhuma faixa de áudio retornada).',
      );
    } else {
      for (const audioTrack of audioTracks) {
        await audioTrack
          .applyConstraints({
            echoCancellation: false,
            noiseSuppression: false,
            autoGainControl: false,
          })
          .catch(() => {});
      }
    }

    return { stream, audioHandle: null };
  }

  const videoStream = await mediaDevices.getUserMedia({
    audio: false,
    video: getDesktopVideoConstraints(selection.videoSource.id, selection.quality),
  });
  applyVideoContentHint(videoStream.getVideoTracks()[0], selection.quality);

  if (selection.audioMode !== 'none' && selection.captureMethod === 'pcm-ipc') {
    let audioHandle: PcmAudioStreamHandle;
    try {
      audioHandle = await startPcmAudio(
        {
          mode: selection.audioMode,
          appIndex: selection.appIndex,
          appName: selection.appName,
          binary: selection.binary,
          pid: selection.pid,
          videoSourceId: selection.videoSource.id,
        },
        onAudioError,
      );
    } catch (err) {
      for (const track of videoStream.getTracks()) {
        track.stop();
      }
      throw err;
    }

    const combined = new MediaStream();
    for (const track of videoStream.getVideoTracks()) {
      combined.addTrack(track);
    }
    combined.addTrack(audioHandle.track);

    return { stream: combined, audioHandle };
  }

  return { stream: videoStream, audioHandle: null };
}
