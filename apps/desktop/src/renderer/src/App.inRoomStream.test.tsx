// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServerMessage } from '@p2p/shared';

const signalingSendMock = vi.fn();
let signalingMessageHandler: ((msg: ServerMessage) => void) | null = null;
const peerManagerSetLocalStreamMock = vi.fn();
const peerManagerClearLocalStreamMock = vi.fn();
const captureMediaStreamMock = vi.fn();

vi.mock('./webrtc/signalingClient', () => ({
  SignalingClient: class MockSignalingClient {
    connect = vi.fn(async () => {});
    disconnect = vi.fn();
    isConnected = vi.fn(() => true);
    send = signalingSendMock;
    onMessage = vi.fn((cb: (msg: ServerMessage) => void) => {
      signalingMessageHandler = cb;
      return () => {};
    });
    onClose = vi.fn(() => () => {});
    onReconnecting = vi.fn(() => () => {});
    onReconnect = vi.fn(() => () => {});
    onError = vi.fn(() => () => {});
  },
}));

vi.mock('./webrtc/peerManager', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./webrtc/peerManager')>();
  return {
    ...actual,
    RoomPeerManager: class MockRoomPeerManager {
      setInitialPeers = vi.fn();
      setLocalStream = peerManagerSetLocalStreamMock;
      clearLocalStream = peerManagerClearLocalStreamMock;
      detachLocalStream = vi.fn();
      closeAll = vi.fn();
      handlePeerJoined = vi.fn();
      handlePeerLeft = vi.fn();
      handlePeerStreamStopped = vi.fn();
      handleReceiverState = vi.fn();
      handleSignalMessage = vi.fn();
      collectInboundVideoStats = vi.fn(async () => ({}));
      getEffectiveOutboundEncoding = vi.fn(() => undefined);
    },
  };
});

vi.mock('./audio/mediaCapture', async () => {
  const actual =
    await vi.importActual<typeof import('./audio/mediaCapture')>('./audio/mediaCapture');
  return {
    ...actual,
    captureMediaStream: (...args: unknown[]) => captureMediaStreamMock(...args),
  };
});

import { App } from './App';

function createFakeStream() {
  const videoTrack = {
    kind: 'video',
    readyState: 'live',
    enabled: true,
    stop: vi.fn(),
  } as unknown as MediaStreamTrack;
  return {
    getTracks: () => [videoTrack],
    getVideoTracks: () => [videoTrack],
    getAudioTracks: () => [],
  } as unknown as MediaStream;
}

function stubElectronAPI() {
  const api = {
    listVideoSources: vi.fn(async () => [
      {
        id: 'screen:0:0',
        name: 'Tela Principal',
        kind: 'screen' as const,
        thumbnailDataUrl: 'data:image/jpeg;base64,AAAA',
      },
    ]),
    listAudioSources: vi.fn(async () => ({
      platform: 'linux' as const,
      captureMethod: 'pcm-ipc' as const,
      supportsSystemAudio: true,
      supportsAppIsolation: true,
      defaultSinkName: 'alsa_output.test',
      apps: [],
    })),
    getAppVersion: vi.fn(async () => '0.3.6'),
    getUpdateStatus: vi.fn(async () => ({ state: 'idle' })),
    onUpdateStatus: vi.fn(() => () => {}),
    checkForUpdates: vi.fn(async () => ({ state: 'idle' })),
    installUpdate: vi.fn(async () => {}),
    openReleasesPage: vi.fn(async () => {}),
    setBackgroundThrottling: vi.fn(async () => {}),
    log: vi.fn(),
  };
  Object.defineProperty(window, 'electronAPI', { value: api, configurable: true });
  return api;
}

async function enterEmptyRoom() {
  render(<App />);
  fireEvent.click(screen.getByRole('button', { name: 'Criar Sala Vazia' }));
  await waitFor(() => expect(signalingMessageHandler).not.toBeNull());
  act(() => {
    signalingMessageHandler!({
      type: 'room-created',
      roomCode: 'TESTE1',
      peerId: 'peer-local',
      displayName: 'Você',
      protocolVersion: 1,
    });
  });
  await screen.findByText('Ninguém está transmitindo no momento.');
}

describe('App in-room stream start & switch', () => {
  beforeEach(() => {
    signalingSendMock.mockClear();
    signalingMessageHandler = null;
    peerManagerSetLocalStreamMock.mockClear();
    peerManagerClearLocalStreamMock.mockClear();
    captureMediaStreamMock.mockReset();
    window.localStorage.clear();
    window.localStorage.setItem(
      'salinha.signalingUrlHistory',
      JSON.stringify(['ws://localhost:8080']),
    );
    stubElectronAPI();
    vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    Reflect.deleteProperty(window, 'electronAPI');
  });

  it('shows participant names in the room count tooltip', async () => {
    await enterEmptyRoom();

    act(() => {
      signalingMessageHandler!({
        type: 'peer-joined',
        peer: { peerId: 'peer-alice', displayName: 'Alice', isStreaming: false },
      });
    });

    const roomCount = await screen.findByText('2 na sala');
    expect(roomCount.getAttribute('title')).toBe('Participantes:\nVocê\nAlice');
    expect(roomCount.getAttribute('aria-label')).toBe('2 na sala: Você, Alice');
  });

  it('activates local stream UI and notifies signaling when starting stream inside a room', async () => {
    const fakeStream = createFakeStream();
    captureMediaStreamMock.mockResolvedValue({ stream: fakeStream, audioHandle: null });

    await enterEmptyRoom();

    // Open source picker from empty stage
    const startButtons = screen.getAllByRole('button', { name: 'Transmitir Tela' });
    fireEvent.click(startButtons[startButtons.length - 1]!);

    await screen.findByText('Tela Principal');
    fireEvent.click(screen.getByRole('button', { name: 'Iniciar Transmissão' }));

    await screen.findByRole('button', { name: 'Parar Transmissão' });
    expect(screen.getByRole('button', { name: 'Trocar Tela / Áudio' })).toBeTruthy();
    expect(screen.queryByText('Ninguém está transmitindo no momento.')).toBeNull();
    expect(peerManagerSetLocalStreamMock).toHaveBeenCalledWith(fakeStream, expect.any(String));
    expect(signalingSendMock).toHaveBeenCalledWith({ type: 'stream-state', isStreaming: true });
  });

  it('rolls back local streaming state when switching source inside a room fails', async () => {
    const fakeStream = createFakeStream();
    captureMediaStreamMock
      .mockResolvedValueOnce({ stream: fakeStream, audioHandle: null })
      .mockRejectedValueOnce(new Error('Falha ao capturar nova fonte'));

    await enterEmptyRoom();

    const startButtons = screen.getAllByRole('button', { name: 'Transmitir Tela' });
    fireEvent.click(startButtons[startButtons.length - 1]!);
    await screen.findByText('Tela Principal');
    fireEvent.click(screen.getByRole('button', { name: 'Iniciar Transmissão' }));
    await screen.findByRole('button', { name: 'Parar Transmissão' });

    signalingSendMock.mockClear();
    peerManagerClearLocalStreamMock.mockClear();

    fireEvent.click(screen.getByRole('button', { name: 'Trocar Tela / Áudio' }));
    await screen.findByText('Tela Principal');
    fireEvent.click(screen.getByRole('button', { name: 'Iniciar Transmissão' }));

    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('Falha ao capturar nova fonte');
    expect(screen.queryByRole('button', { name: 'Parar Transmissão' })).toBeNull();
    expect(peerManagerClearLocalStreamMock).toHaveBeenCalledTimes(1);
    expect(signalingSendMock).toHaveBeenCalledWith({ type: 'stream-state', isStreaming: false });
  });
});
