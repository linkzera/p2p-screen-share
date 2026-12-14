// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServerMessage } from '@p2p/shared';

import { AUTO_REJOIN_MAX_ATTEMPTS } from './hooks/useRoomSession';

const signalingSendMock = vi.fn();
const signalingDisconnectMock = vi.fn();
let signalingMessageHandler: ((msg: ServerMessage) => void) | null = null;
let signalingReconnectingHandler: ((attempt: number, delayMs: number) => void) | null = null;

vi.mock('./webrtc/signalingClient', () => ({
  SignalingClient: class MockSignalingClient {
    connect = vi.fn(async () => {});
    disconnect = signalingDisconnectMock;
    isConnected = vi.fn(() => false);
    send = signalingSendMock;
    onMessage = vi.fn((cb: (msg: ServerMessage) => void) => {
      signalingMessageHandler = cb;
      return () => {};
    });
    onClose = vi.fn(() => () => {});
    onReconnecting = vi.fn((cb: (attempt: number, delayMs: number) => void) => {
      signalingReconnectingHandler = cb;
      return () => {};
    });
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
      setLocalStream = vi.fn();
      clearLocalStream = vi.fn();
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

import { App } from './App';

function stubElectronAPI() {
  const api = {
    listVideoSources: vi.fn(async () => []),
    listAudioSources: vi.fn(async () => ({
      platform: 'linux' as const,
      captureMethod: 'pcm-ipc' as const,
      supportsSystemAudio: true,
      supportsAppIsolation: true,
      defaultSinkName: 'alsa_output.test',
      apps: [],
    })),
    getAppVersion: vi.fn(async () => '0.7.0'),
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

describe('App auto-rejoin give-up and ROOM_ENDED', () => {
  beforeEach(() => {
    signalingSendMock.mockClear();
    signalingDisconnectMock.mockClear();
    signalingMessageHandler = null;
    signalingReconnectingHandler = null;
    window.localStorage.clear();
    window.localStorage.setItem(
      'salinha.signalingUrlHistory',
      JSON.stringify(['ws://localhost:8080']),
    );
    stubElectronAPI();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    Reflect.deleteProperty(window, 'electronAPI');
  });

  it('keeps trying to reconnect within the attempt cap and shows the reconnect banner', async () => {
    await enterEmptyRoom();

    act(() => {
      signalingReconnectingHandler!(1, 1000);
    });

    expect(await screen.findByText(/Sem sinalização — reconectando \(tentativa 1/)).toBeTruthy();
    // Continua na sala (não desiste antes do limite).
    expect(screen.queryByRole('button', { name: 'Criar Sala Vazia' })).toBeNull();
    expect(signalingDisconnectMock).not.toHaveBeenCalled();

    act(() => {
      signalingReconnectingHandler!(AUTO_REJOIN_MAX_ATTEMPTS, 15_000);
    });

    expect(screen.queryByRole('button', { name: 'Criar Sala Vazia' })).toBeNull();
    expect(signalingDisconnectMock).not.toHaveBeenCalled();
  });

  it('gives up auto-rejoining after the attempt cap and returns to the lobby with an error', async () => {
    await enterEmptyRoom();

    act(() => {
      signalingReconnectingHandler!(AUTO_REJOIN_MAX_ATTEMPTS + 1, 15_000);
    });

    expect(
      await screen.findByText('Conexão com a sala perdida. Entre novamente quando quiser.'),
    ).toBeTruthy();
    expect(await screen.findByRole('button', { name: 'Criar Sala Vazia' })).toBeTruthy();
    expect(screen.queryByText(/Sem sinalização — reconectando/)).toBeNull();
    expect(signalingDisconnectMock).toHaveBeenCalled();
  });

  it('returns to the lobby when the server reports the room was ended (ROOM_ENDED)', async () => {
    await enterEmptyRoom();

    act(() => {
      signalingMessageHandler!({
        type: 'error',
        code: 'ROOM_ENDED',
        message: 'A sala foi encerrada. Crie ou entre em outra sala.',
      });
    });

    expect(
      await screen.findByText('A sala foi encerrada. Crie ou entre em outra sala.'),
    ).toBeTruthy();
    expect(await screen.findByRole('button', { name: 'Criar Sala Vazia' })).toBeTruthy();
    expect(signalingDisconnectMock).toHaveBeenCalled();
  });
});
