import { describe, expect, it, vi } from 'vitest';
import { captureMediaStream, type CaptureSelection } from './mediaCapture';

function createFakeTrack(kind: 'video' | 'audio') {
  return {
    kind,
    stop: vi.fn(),
    applyConstraints: vi.fn().mockResolvedValue(undefined),
  } as unknown as MediaStreamTrack;
}

function createFakeStream(tracks: MediaStreamTrack[]) {
  return {
    getTracks: () => tracks,
    getVideoTracks: () => tracks.filter((t) => t.kind === 'video'),
    getAudioTracks: () => tracks.filter((t) => t.kind === 'audio'),
    addTrack: vi.fn((t: MediaStreamTrack) => {
      tracks.push(t);
    }),
  } as unknown as MediaStream;
}

const baseVideoSource = {
  id: 'screen:0:0',
  name: 'Entire screen',
  kind: 'screen' as const,
  thumbnailDataUrl: 'data:image/png;base64,AAA',
};

describe('captureMediaStream', () => {
  it('uses prepareDisplayMedia + getDisplayMedia on Windows display-media system audio', async () => {
    const videoTrack = createFakeTrack('video');
    const audioTrack = createFakeTrack('audio');
    const displayStream = createFakeStream([videoTrack, audioTrack]);

    const prepareDisplayMedia = vi.fn().mockResolvedValue(undefined);
    const getDisplayMedia = vi.fn().mockResolvedValue(displayStream);
    const getUserMedia = vi.fn();
    const startPcmAudio = vi.fn();
    const onAudioError = vi.fn();

    const selection: CaptureSelection = {
      videoSource: baseVideoSource,
      audioMode: 'system',
      captureMethod: 'display-media',
      quality: '1080p60',
    };

    const result = await captureMediaStream(selection, {
      electronAPI: { prepareDisplayMedia },
      mediaDevices: { getDisplayMedia, getUserMedia },
      startPcmAudio,
      onAudioError,
    });

    expect(prepareDisplayMedia).toHaveBeenCalledWith({
      videoSourceId: 'screen:0:0',
      captureSystemAudio: true,
    });
    expect(getDisplayMedia).toHaveBeenCalledWith({
      video: { width: { max: 1920 }, height: { max: 1080 }, frameRate: { max: 60 } },
      audio: true,
    });
    expect(getUserMedia).not.toHaveBeenCalled();
    expect(startPcmAudio).not.toHaveBeenCalled();
    expect(audioTrack.applyConstraints).toHaveBeenCalledWith({
      echoCancellation: false,
      noiseSuppression: false,
      autoGainControl: false,
    });
    expect(onAudioError).not.toHaveBeenCalled();
    expect(result.stream).toBe(displayStream);
    expect(result.audioHandle).toBeNull();
  });

  it('reports an audio error when Windows getDisplayMedia returns no audio track', async () => {
    const videoTrack = createFakeTrack('video');
    const displayStream = createFakeStream([videoTrack]);

    const onAudioError = vi.fn();
    const result = await captureMediaStream(
      {
        videoSource: baseVideoSource,
        audioMode: 'system',
        captureMethod: 'display-media',
        quality: '1080p30',
      },
      {
        electronAPI: { prepareDisplayMedia: vi.fn().mockResolvedValue(undefined) },
        mediaDevices: {
          getDisplayMedia: vi.fn().mockResolvedValue(displayStream),
          getUserMedia: vi.fn(),
        },
        onAudioError,
      },
    );

    expect(onAudioError).toHaveBeenCalledTimes(1);
    expect(result.stream).toBe(displayStream);
  });

  it('uses getUserMedia + startPcmAudio on Linux pcm-ipc and stops video if audio fails', async () => {
    const videoTrack = createFakeTrack('video');
    const videoStream = createFakeStream([videoTrack]);
    const audioTrack = createFakeTrack('audio');
    const fakeHandle = { track: audioTrack, stop: vi.fn().mockResolvedValue(undefined) };

    const originalMediaStream = globalThis.MediaStream;
    globalThis.MediaStream = class FakeMediaStream {
      private tracks: MediaStreamTrack[] = [];
      addTrack(t: MediaStreamTrack) {
        this.tracks.push(t);
      }
      getTracks() {
        return this.tracks;
      }
    } as unknown as typeof MediaStream;

    try {
      const startPcmAudio = vi.fn().mockResolvedValue(fakeHandle);
      const result = await captureMediaStream(
        {
          videoSource: baseVideoSource,
          audioMode: 'app',
          captureMethod: 'pcm-ipc',
          appIndex: 23098,
          appName: 'vesktop',
          binary: 'vesktop',
          pid: '84783',
          quality: '1080p30',
        },
        {
          electronAPI: { prepareDisplayMedia: vi.fn() },
          mediaDevices: {
            getUserMedia: vi.fn().mockResolvedValue(videoStream),
            getDisplayMedia: vi.fn(),
          },
          startPcmAudio,
        },
      );

      expect(startPcmAudio).toHaveBeenCalledWith(
        {
          mode: 'app',
          appIndex: 23098,
          appName: 'vesktop',
          binary: 'vesktop',
          pid: '84783',
          videoSourceId: 'screen:0:0',
        },
        undefined,
      );
      expect(result.audioHandle).toBe(fakeHandle);
      expect(result.stream.getTracks()).toEqual([videoTrack, audioTrack]);

      await expect(
        captureMediaStream(
          {
            videoSource: baseVideoSource,
            audioMode: 'system',
            captureMethod: 'pcm-ipc',
            quality: '720p30',
          },
          {
            electronAPI: { prepareDisplayMedia: vi.fn() },
            mediaDevices: {
              getUserMedia: vi.fn().mockResolvedValue(videoStream),
              getDisplayMedia: vi.fn(),
            },
            startPcmAudio: vi.fn().mockRejectedValue(new Error('parecord failed')),
          },
        ),
      ).rejects.toThrow('parecord failed');

      expect(videoTrack.stop).toHaveBeenCalled();
    } finally {
      globalThis.MediaStream = originalMediaStream;
    }
  });
});
