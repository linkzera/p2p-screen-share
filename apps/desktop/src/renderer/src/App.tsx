import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  MAX_DISPLAY_NAME_LENGTH,
  MAX_ROOM_CODE_LENGTH,
  MIN_ROOM_CODE_LENGTH,
  isValidRoomCode,
  normalizeRoomCode,
  sanitizeDisplayName,
  type PeerInfo,
} from '@p2p/shared';
import { captureMediaStream, type CaptureSelection, type QualityPreset } from './audio/mediaCapture';
import type { PcmAudioStreamHandle } from './audio/pcmAudioStream';
import {
  loadSavedPeerAudioSettings,
  removePeerAudioSetting,
  resolvePeerAudioSetting,
  saveSavedPeerAudioSettings,
  setPeerVolume,
  togglePeerMute,
  upsertSavedPeerAudioSetting,
  type PeerAudioSettingsMap,
} from './audio/peerAudioSettings';
import { SourcePickerModal } from './components/SourcePickerModal';
import { StreamTile } from './components/StreamTile';
import { UpdateBanner } from './components/UpdateBanner';
import { RoomPeerManager } from './webrtc/peerManager';
import { SignalingClient } from './webrtc/signalingClient';
import {
  hideStream,
  isStreamHidden,
  partitionStreamsByVisibility,
  showStream,
  syncRemoteStreamTracks,
} from './webrtc/streamVisibility';
import type { UpdateStatus } from '../../main/updater';
import {
  MAX_ROOM_HISTORY,
  MAX_SIGNALING_HISTORY,
  ROOM_CODES_KEY,
  SIGNALING_URLS_KEY,
  addToHistory,
  clearHistory,
  loadDisplayName,
  loadHistory,
  saveDisplayName,
  saveHistory,
} from './storage/history';

type PickerIntent = 'create-and-stream' | 'in-room-stream';

function formatAudioLabel(selection: CaptureSelection): string {
  if (selection.audioMode === 'none') return 'Sem áudio';
  if (selection.audioMode === 'system') return 'Áudio: Sistema';
  return `Áudio: ${selection.appName || `App #${selection.appIndex}`}`;
}

export function App() {
  const [inRoom, setInRoom] = useState(false);
  const [isLocalStreaming, setIsLocalStreaming] = useState(false);
  const [localPeerId, setLocalPeerId] = useState('');
  const [localDisplayName, setLocalDisplayName] = useState('');
  const [displayNameInput, setDisplayNameInput] = useState(() =>
    loadDisplayName(window.localStorage),
  );
  const [signalingHistory, setSignalingHistory] = useState<string[]>(() =>
    loadHistory(window.localStorage, SIGNALING_URLS_KEY),
  );
  const [roomHistory, setRoomHistory] = useState<string[]>(() =>
    loadHistory(window.localStorage, ROOM_CODES_KEY),
  );
  const [signalingUrl, setSignalingUrl] = useState(() => {
    const saved = loadHistory(window.localStorage, SIGNALING_URLS_KEY);
    return saved[0] || import.meta.env.VITE_SIGNALING_URL || 'ws://localhost:8787';
  });
  const [roomCodeInput, setRoomCodeInput] = useState(() => {
    const saved = loadHistory(window.localStorage, ROOM_CODES_KEY);
    return saved[0] || '';
  });
  const [activeRoomCode, setActiveRoomCode] = useState('');
  const [connectionState, setConnectionState] = useState<string>('Desconectado');
  const [isSignalingConnected, setIsSignalingConnected] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const [activeAudioLabel, setActiveAudioLabel] = useState<string>('');
  const [localStream, setLocalStream] = useState<MediaStream | null>(null);
  const [peers, setPeers] = useState<PeerInfo[]>([]);
  const [remoteStreams, setRemoteStreams] = useState<Record<string, MediaStream>>({});
  const [remoteConnectionStates, setRemoteConnectionStates] = useState<Record<string, string>>({});
  const [peerAudioSettings, setPeerAudioSettings] = useState<PeerAudioSettingsMap>({});
  const [savedPeerAudioSettings, setSavedPeerAudioSettings] = useState<PeerAudioSettingsMap>(() =>
    loadSavedPeerAudioSettings(window.localStorage),
  );
  const [hiddenStreamIds, setHiddenStreamIds] = useState<string[]>([]);
  const [focusedStreamId, setFocusedStreamId] = useState<string | null>(null);
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus>({ state: 'idle' });
  const [appVersion, setAppVersion] = useState<string>('');
  const [installingUpdate, setInstallingUpdate] = useState<boolean>(false);

  const inRoomRef = useRef(inRoom);
  inRoomRef.current = inRoom;
  const activeRoomCodeRef = useRef(activeRoomCode);
  activeRoomCodeRef.current = activeRoomCode;
  const localDisplayNameRef = useRef(localDisplayName);
  localDisplayNameRef.current = localDisplayName;
  const isReconnectingRef = useRef(false);
  const isLocalStreamingRef = useRef(isLocalStreaming);
  isLocalStreamingRef.current = isLocalStreaming;
  const localStreamRef = useRef<MediaStream | null>(localStream);
  localStreamRef.current = localStream;
  const audioHandleRef = useRef<PcmAudioStreamHandle | null>(null);
  const signalingRef = useRef<SignalingClient | null>(null);
  const peerManagerRef = useRef<RoomPeerManager | null>(null);
  const pickerIntentRef = useRef<PickerIntent>('create-and-stream');
  const activeQualityRef = useRef<QualityPreset>('720p30');
  const peersRef = useRef(peers);
  peersRef.current = peers;
  const peerAudioSettingsRef = useRef(peerAudioSettings);
  peerAudioSettingsRef.current = peerAudioSettings;
  const savedPeerAudioSettingsRef = useRef(savedPeerAudioSettings);
  savedPeerAudioSettingsRef.current = savedPeerAudioSettings;

  const stopLocalMedia = useCallback(async () => {
    if (audioHandleRef.current) {
      await audioHandleRef.current.stop();
      audioHandleRef.current = null;
    }
    if (localStreamRef.current) {
      for (const track of localStreamRef.current.getTracks()) {
        track.stop();
      }
      localStreamRef.current = null;
    }
    setLocalStream(null);
    setActiveAudioLabel('');
  }, []);

  const cleanupSession = useCallback(async () => {
    peerManagerRef.current?.closeAll();
    peerManagerRef.current = null;
    signalingRef.current?.disconnect();
    signalingRef.current = null;
    await stopLocalMedia();
    setInRoom(false);
    setIsLocalStreaming(false);
    setLocalPeerId('');
    setLocalDisplayName('');
    setActiveRoomCode('');
    setPeers([]);
    setRemoteStreams({});
    setRemoteConnectionStates({});
    setPeerAudioSettings({});
    setHiddenStreamIds([]);
    setFocusedStreamId(null);
    setIsSignalingConnected(false);
    isReconnectingRef.current = false;
    setConnectionState('Desconectado');
  }, [stopLocalMedia]);

  useEffect(() => {
    void window.electronAPI.setBackgroundThrottling?.(!(inRoom || isLocalStreaming)).catch(() => {});
  }, [inRoom, isLocalStreaming]);

  useEffect(() => {
    const unsubscribe = window.electronAPI.onUpdateStatus((status) => {
      setUpdateStatus(status);
    });
    void window.electronAPI.getUpdateStatus().then(setUpdateStatus).catch(() => {});
    void window.electronAPI.getAppVersion().then(setAppVersion).catch(() => {});
    return () => {
      unsubscribe();
      void cleanupSession();
    };
  }, [cleanupSession]);

  useEffect(() => {
    if (updateStatus.state !== 'not-available' || !updateStatus.manual) return;
    const timer = setTimeout(() => {
      setUpdateStatus((prev) =>
        prev.state === 'not-available' && prev.manual ? { state: 'idle' } : prev,
      );
    }, 5000);
    return () => clearTimeout(timer);
  }, [updateStatus]);

  useEffect(() => {
    syncRemoteStreamTracks(remoteStreams, hiddenStreamIds);
  }, [remoteStreams, hiddenStreamIds]);

  const recordSignalingUrl = useCallback((url: string) => {
    setSignalingHistory((prev) => {
      const next = addToHistory(prev, url, MAX_SIGNALING_HISTORY);
      saveHistory(window.localStorage, SIGNALING_URLS_KEY, next);
      return next;
    });
  }, []);

  const recordRoomCode = useCallback((code: string) => {
    setRoomHistory((prev) => {
      const next = addToHistory(prev, code, MAX_ROOM_HISTORY);
      saveHistory(window.localStorage, ROOM_CODES_KEY, next);
      return next;
    });
  }, []);

  const startCaptureWithSelection = async (selection: CaptureSelection): Promise<MediaStream> => {
    await stopLocalMedia();

    const { stream, audioHandle } = await captureMediaStream(selection, {
      onAudioError: (msg) => setError(`Áudio: ${msg}`),
    });

    audioHandleRef.current = audioHandle;
    localStreamRef.current = stream;
    setLocalStream(stream);
    setActiveAudioLabel(formatAudioLabel(selection));
    return stream;
  };

  const createRoomPeerManager = useCallback(
    (client: SignalingClient, peerId: string): RoomPeerManager => {
      return new RoomPeerManager(client, peerId, {
        onRemoteStream: (remotePeerId, stream) => {
          setRemoteStreams((prev) => ({ ...prev, [remotePeerId]: stream }));
        },
        onRemoteStreamRemoved: (remotePeerId) => {
          setRemoteStreams((prev) => {
            if (!(remotePeerId in prev)) return prev;
            const { [remotePeerId]: _, ...rest } = prev;
            return rest;
          });
          setRemoteConnectionStates((prev) => {
            if (!(remotePeerId in prev)) return prev;
            const { [remotePeerId]: _, ...rest } = prev;
            return rest;
          });
          setFocusedStreamId((prev) => (prev === remotePeerId ? null : prev));
        },
        onInboundStateChange: (remotePeerId, state) => {
          setRemoteConnectionStates((prev) => ({ ...prev, [remotePeerId]: state }));
        },
      });
    },
    [],
  );

  const connectAndSetupRoom = useCallback(
    async (
      onConnected: (client: SignalingClient) => void,
      initialStream: MediaStream | null,
    ): Promise<void> => {
      const trimmedUrl = signalingUrl.trim();
      const client = new SignalingClient();
      await client.connect(trimmedUrl);
      setIsSignalingConnected(true);
      recordSignalingUrl(trimmedUrl);
      signalingRef.current = client;

      const sanitizedName = sanitizeDisplayName(displayNameInput);
      saveDisplayName(window.localStorage, sanitizedName);

      client.onMessage((msg) => {
        switch (msg.type) {
          case 'room-created': {
            const manager = createRoomPeerManager(client, msg.peerId);
            peerManagerRef.current = manager;
            setLocalPeerId(msg.peerId);
            setLocalDisplayName(msg.displayName);
            setActiveRoomCode(msg.roomCode);
            setPeers([]);
            setInRoom(true);
            setIsSignalingConnected(true);
            setConnectionState('Na sala (P2P)');

            if (initialStream) {
              manager.setLocalStream(initialStream, activeQualityRef.current);
              setIsLocalStreaming(true);
              client.send({ type: 'stream-state', isStreaming: true });
            } else {
              setIsLocalStreaming(false);
            }
            break;
          }
          case 'room-joined': {
            peerManagerRef.current?.closeAll();
            const manager = createRoomPeerManager(client, msg.peerId);
            peerManagerRef.current = manager;
            manager.setInitialPeers(msg.peers.map((p) => p.peerId));
            setLocalPeerId(msg.peerId);
            setLocalDisplayName(msg.displayName);
            setActiveRoomCode(msg.roomCode);
            setPeers(msg.peers);
            setRemoteStreams({});
            setRemoteConnectionStates({});
            const peerIdSet = new Set(msg.peers.map((p) => p.peerId));
            setHiddenStreamIds((prev) => prev.filter((id) => id === 'local' || peerIdSet.has(id)));
            setInRoom(true);
            setIsSignalingConnected(true);
            isReconnectingRef.current = false;
            setError(null);
            setConnectionState('Na sala (P2P)');

            const activeLocalStream = localStreamRef.current;
            const hasLiveLocalStream =
              isLocalStreamingRef.current &&
              activeLocalStream !== null &&
              activeLocalStream.getTracks().some((t) => t.readyState === 'live');
            if (hasLiveLocalStream) {
              manager.setLocalStream(activeLocalStream, activeQualityRef.current);
              setIsLocalStreaming(true);
              client.send({ type: 'stream-state', isStreaming: true });
            } else {
              setIsLocalStreaming(false);
            }
            break;
          }
          case 'peer-joined': {
            setPeers((prev) => {
              const filtered = prev.filter((p) => p.peerId !== msg.peer.peerId);
              return [...filtered, msg.peer];
            });
            peerManagerRef.current?.handlePeerJoined(msg.peer.peerId);
            break;
          }
          case 'peer-left': {
            setPeers((prev) => prev.filter((p) => p.peerId !== msg.peerId));
            setPeerAudioSettings((prev) => removePeerAudioSetting(prev, msg.peerId));
            setHiddenStreamIds((prev) => showStream(prev, msg.peerId));
            peerManagerRef.current?.handlePeerLeft(msg.peerId);
            break;
          }
          case 'peer-stream-state': {
            setPeers((prev) =>
              prev.map((p) =>
                p.peerId === msg.peerId ? { ...p, isStreaming: msg.isStreaming } : p,
              ),
            );
            if (!msg.isStreaming) {
              peerManagerRef.current?.handlePeerStreamStopped(msg.peerId);
            }
            break;
          }
          case 'offer':
            void peerManagerRef.current?.handleOffer(msg.fromPeerId, msg.streamPeerId, msg.sdp);
            break;
          case 'answer':
            void peerManagerRef.current?.handleAnswer(msg.fromPeerId, msg.streamPeerId, msg.sdp);
            break;
          case 'ice-candidate':
            void peerManagerRef.current?.handleIceCandidate(
              msg.fromPeerId,
              msg.streamPeerId,
              msg.candidate,
            );
            break;
          case 'error':
            if (isReconnectingRef.current && msg.code === 'ROOM_NOT_FOUND') {
              isReconnectingRef.current = false;
              setIsSignalingConnected(false);
              setConnectionState('Sala encerrada no servidor');
              setError(
                'A sala não existe mais no servidor (ele pode ter reiniciado). Saia e crie uma nova sala.',
              );
            } else {
              setError(msg.message);
              if (!inRoomRef.current) {
                void cleanupSession();
              }
            }
            break;
        }
      });

      client.onClose(() => {
        setIsSignalingConnected(false);
        setConnectionState('Sinalização desconectada');
      });

      client.onReconnecting((attempt) => {
        isReconnectingRef.current = true;
        setIsSignalingConnected(false);
        setConnectionState(
          attempt > 1
            ? `Reconectando sinalização (${attempt})...`
            : 'Reconectando sinalização...',
        );
      });

      client.onReconnect(() => {
        if (inRoomRef.current && activeRoomCodeRef.current) {
          const name = localDisplayNameRef.current;
          try {
            client.send(
              name
                ? { type: 'join-room', roomCode: activeRoomCodeRef.current, displayName: name }
                : { type: 'join-room', roomCode: activeRoomCodeRef.current },
            );
          } catch {
            // Ignore transient send error; close/reconnect handlers will retry if needed
          }
          return;
        }
        setIsSignalingConnected(true);
      });

      onConnected(client);
    },
    [
      cleanupSession,
      createRoomPeerManager,
      displayNameInput,
      recordSignalingUrl,
      signalingUrl,
    ],
  );

  const handleConfirmSource = async (selection: CaptureSelection) => {
    setPickerOpen(false);
    setError(null);
    activeQualityRef.current = selection.quality;

    if (inRoomRef.current && pickerIntentRef.current === 'in-room-stream') {
      if (!signalingRef.current?.isConnected()) {
        setError('Aguardando reconexão com o servidor de sinalização.');
        return;
      }
      try {
        const stream = await startCaptureWithSelection(selection);
        peerManagerRef.current?.setLocalStream(stream, selection.quality);
        if (!isLocalStreamingRef.current) {
          setIsLocalStreaming(true);
          signalingRef.current?.send({ type: 'stream-state', isStreaming: true });
        }
      } catch (err) {
        await stopLocalMedia();
        if (isLocalStreamingRef.current) {
          peerManagerRef.current?.clearLocalStream();
          setIsLocalStreaming(false);
          try {
            signalingRef.current?.send({ type: 'stream-state', isStreaming: false });
          } catch {
            // Ignore signaling errors if already disconnected
          }
        }
        setError(err instanceof Error ? err.message : 'Erro ao iniciar transmissão.');
      }
      return;
    }

    try {
      const stream = await startCaptureWithSelection(selection);
      const sanitizedName = sanitizeDisplayName(displayNameInput);
      await connectAndSetupRoom((client) => {
        client.send(
          sanitizedName ? { type: 'create-room', displayName: sanitizedName } : { type: 'create-room' },
        );
      }, stream);
    } catch (err) {
      await cleanupSession();
      setError(err instanceof Error ? err.message : 'Erro ao criar sala.');
    }
  };

  const handleCreateEmptyRoom = async () => {
    setError(null);
    try {
      const sanitizedName = sanitizeDisplayName(displayNameInput);
      await connectAndSetupRoom((client) => {
        client.send(
          sanitizedName ? { type: 'create-room', displayName: sanitizedName } : { type: 'create-room' },
        );
      }, null);
    } catch (err) {
      await cleanupSession();
      setError(err instanceof Error ? err.message : 'Erro ao criar sala.');
    }
  };

  const handleJoinRoom = async () => {
    setError(null);
    const code = normalizeRoomCode(roomCodeInput);
    if (!isValidRoomCode(code)) {
      setError(
        `Código de sala inválido. Use de ${MIN_ROOM_CODE_LENGTH} a ${MAX_ROOM_CODE_LENGTH} letras, números ou hífen (ex.: SALINHA).`,
      );
      return;
    }

    try {
      const sanitizedName = sanitizeDisplayName(displayNameInput);
      recordRoomCode(code);
      await connectAndSetupRoom((client) => {
        client.send(
          sanitizedName
            ? { type: 'join-room', roomCode: code, displayName: sanitizedName }
            : { type: 'join-room', roomCode: code },
        );
      }, null);
    } catch (err) {
      await cleanupSession();
      setError(err instanceof Error ? err.message : 'Erro ao entrar na sala.');
    }
  };

  const handleStopLocalStream = async () => {
    peerManagerRef.current?.clearLocalStream();
    await stopLocalMedia();
    setIsLocalStreaming(false);
    setHiddenStreamIds((prev) => showStream(prev, 'local'));
    setFocusedStreamId((prev) => (prev === 'local' ? null : prev));
    try {
      signalingRef.current?.send({ type: 'stream-state', isStreaming: false });
    } catch {
      // Ignore if signaling is closed
    }
  };

  const handleLeaveRoom = async () => {
    try {
      signalingRef.current?.send({ type: 'leave-room' });
    } catch {
      // Ignore if signaling is already closed
    }
    await cleanupSession();
  };

  const handleCopyCode = async () => {
    if (!activeRoomCode) return;
    await navigator.clipboard.writeText(activeRoomCode);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  const handleHideStream = useCallback((streamId: string) => {
    setHiddenStreamIds((prev) => hideStream(prev, streamId));
    setFocusedStreamId((prev) => (prev === streamId ? null : prev));
  }, []);

  const handleShowStream = useCallback((streamId: string) => {
    setHiddenStreamIds((prev) => showStream(prev, streamId));
  }, []);

  const handleShowAllStreams = useCallback(() => {
    setHiddenStreamIds([]);
  }, []);

  const handleTileVolumeChange = useCallback((peerId: string, volume: number) => {
    const peer = peersRef.current.find((p) => p.peerId === peerId);
    const current = resolvePeerAudioSetting(
      peerAudioSettingsRef.current,
      savedPeerAudioSettingsRef.current,
      peerId,
      peer?.displayName,
    );
    const nextSetting = setPeerVolume({ [peerId]: current }, peerId, volume)[peerId]!;
    setPeerAudioSettings((prev) => ({ ...prev, [peerId]: nextSetting }));
    if (peer?.displayName) {
      const nextSaved = upsertSavedPeerAudioSetting(
        savedPeerAudioSettingsRef.current,
        peer.displayName,
        nextSetting,
      );
      setSavedPeerAudioSettings(nextSaved);
      saveSavedPeerAudioSettings(window.localStorage, nextSaved);
    }
  }, []);

  const handleTileToggleMute = useCallback((peerId: string) => {
    const peer = peersRef.current.find((p) => p.peerId === peerId);
    const current = resolvePeerAudioSetting(
      peerAudioSettingsRef.current,
      savedPeerAudioSettingsRef.current,
      peerId,
      peer?.displayName,
    );
    const nextSetting = togglePeerMute({ [peerId]: current }, peerId)[peerId]!;
    setPeerAudioSettings((prev) => ({ ...prev, [peerId]: nextSetting }));
    if (peer?.displayName) {
      const nextSaved = upsertSavedPeerAudioSetting(
        savedPeerAudioSettingsRef.current,
        peer.displayName,
        nextSetting,
      );
      setSavedPeerAudioSettings(nextSaved);
      saveSavedPeerAudioSettings(window.localStorage, nextSaved);
    }
  }, []);

  const handleTileToggleFocus = useCallback((tileId: string) => {
    setFocusedStreamId((prev) => (prev === tileId ? null : tileId));
  }, []);

  const activeTiles = useMemo(() => {
    const tiles: Array<{
      id: string;
      label: string;
      stream: MediaStream | null;
      isLocal: boolean;
      audioBadge?: string;
      statusText?: string;
    }> = [];

    if (isLocalStreaming && localStream) {
      tiles.push({
        id: 'local',
        label: `${localDisplayName || 'Você'} (Você)`,
        stream: localStream,
        isLocal: true,
        audioBadge: activeAudioLabel || undefined,
      });
    }

    for (const peer of peers) {
      const stream = remoteStreams[peer.peerId] ?? null;
      if (!peer.isStreaming && !stream) continue;
      const rtcState = remoteConnectionStates[peer.peerId];
      tiles.push({
        id: peer.peerId,
        label: peer.displayName,
        stream,
        isLocal: false,
        statusText: rtcState && rtcState !== 'connected' ? rtcState : undefined,
      });
    }

    return tiles;
  }, [
    activeAudioLabel,
    isLocalStreaming,
    localDisplayName,
    localStream,
    peers,
    remoteConnectionStates,
    remoteStreams,
  ]);

  const { visible: visibleTiles, hidden: hiddenTiles } = useMemo(
    () => partitionStreamsByVisibility(activeTiles, hiddenStreamIds),
    [activeTiles, hiddenStreamIds],
  );

  const hasFocus =
    focusedStreamId !== null && visibleTiles.some((tile) => tile.id === focusedStreamId);
  const gridCountClass =
    visibleTiles.length <= 1
      ? 'count-1'
      : visibleTiles.length <= 4
        ? 'count-2'
        : 'count-3';

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <span className="brand-dot" />
          <span>Salinha P2P</span>
          {appVersion && <span className="version-badge">v{appVersion}</span>}
        </div>
        <div className="topbar-right">
          {updateStatus.state !== 'downloaded' && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={updateStatus.state === 'checking' || updateStatus.state === 'downloading'}
              onClick={() => {
                void window.electronAPI
                  .checkForUpdates()
                  .then(setUpdateStatus)
                  .catch(() => {});
              }}
            >
              {updateStatus.state === 'checking' ? 'Verificando...' : 'Verificar atualização'}
            </button>
          )}
          <div className={`status-pill ${inRoom && isSignalingConnected ? 'connected' : ''}`}>
            {inRoom && isSignalingConnected && isLocalStreaming
              ? 'Transmitindo (P2P)'
              : connectionState}
          </div>
        </div>
      </header>

      <UpdateBanner
        status={updateStatus}
        currentVersion={appVersion}
        installing={installingUpdate}
        onInstall={() => {
          setInstallingUpdate(true);
          void window.electronAPI.installUpdate();
        }}
        onRetry={() => {
          void window.electronAPI
            .checkForUpdates()
            .then(setUpdateStatus)
            .catch(() => {});
        }}
        onOpenReleases={() => {
          void window.electronAPI.openReleasesPage();
        }}
        onDismiss={() => setUpdateStatus({ state: 'idle' })}
      />

      {error && (
        <div style={{ padding: '12px 20px 0' }}>
          <div className="error-banner">{error}</div>
        </div>
      )}

      {!inRoom ? (
        <main className="lobby-container">
          <div className="lobby-card">
            <div>
              <h1>Salinha P2P — Multi-Transmissão</h1>
              <p className="lobby-subtitle">
                Qualquer participante na sala pode transmitir sua tela com áudio isolado e assistir
                aos demais com controle de volume individual.
              </p>
            </div>

            <div className="lobby-fields">
              <div className="field-group">
                <label className="field-label" htmlFor="display-name">
                  Seu Nome (opcional)
                </label>
                <input
                  id="display-name"
                  className="input"
                  value={displayNameInput}
                  onChange={(e) => setDisplayNameInput(e.target.value)}
                  placeholder="Ex: Link"
                  maxLength={MAX_DISPLAY_NAME_LENGTH}
                />
              </div>

              <div className="field-group">
                <label className="field-label" htmlFor="signaling-url">
                  Servidor de Sinalização
                </label>
                <input
                  id="signaling-url"
                  className="input"
                  value={signalingUrl}
                  onChange={(e) => setSignalingUrl(e.target.value)}
                  placeholder="ws://localhost:8787"
                />
                {signalingHistory.length > 0 && (
                  <div className="history-row">
                    {signalingHistory.map((url) => (
                      <button
                        key={url}
                        type="button"
                        className="history-chip"
                        title={url}
                        onClick={() => setSignalingUrl(url)}
                      >
                        {url}
                      </button>
                    ))}
                    <button
                      type="button"
                      className="history-clear"
                      onClick={() => {
                        clearHistory(window.localStorage, SIGNALING_URLS_KEY);
                        setSignalingHistory([]);
                      }}
                    >
                      Limpar
                    </button>
                  </div>
                )}
              </div>
            </div>

            <div className="actions-grid">
              <div className="action-box">
                <h2>Criar Sala</h2>
                <p>Crie uma sala nova e comece transmitindo agora ou entre apenas para assistir.</p>
                <button
                  className="btn btn-primary"
                  onClick={() => {
                    setError(null);
                    pickerIntentRef.current = 'create-and-stream';
                    setPickerOpen(true);
                  }}
                >
                  Criar e Transmitir
                </button>
                <button className="btn btn-secondary" onClick={() => void handleCreateEmptyRoom()}>
                  Criar Sala Vazia
                </button>
              </div>

              <div className="action-box">
                <h2>Entrar na Sala</h2>
                <p>Use um código fixo (ex.: SALINHA) — se a sala ainda não existir, ela é criada automaticamente.</p>
                <input
                  className="input"
                  value={roomCodeInput}
                  onChange={(e) => setRoomCodeInput(e.target.value.toUpperCase())}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      void handleJoinRoom();
                    }
                  }}
                  placeholder="Ex: SALINHA"
                  maxLength={MAX_ROOM_CODE_LENGTH}
                />
                {roomHistory.length > 0 && (
                  <div className="history-row">
                    {roomHistory.map((code) => (
                      <button
                        key={code}
                        type="button"
                        className="history-chip mono"
                        onClick={() => setRoomCodeInput(code)}
                      >
                        {code}
                      </button>
                    ))}
                    <button
                      type="button"
                      className="history-clear"
                      onClick={() => {
                        clearHistory(window.localStorage, ROOM_CODES_KEY);
                        setRoomHistory([]);
                      }}
                    >
                      Limpar
                    </button>
                  </div>
                )}
                <button className="btn btn-secondary" onClick={() => void handleJoinRoom()}>
                  Entrar na Sala
                </button>
              </div>
            </div>
          </div>
        </main>
      ) : (
        <main className="stage-container">
          <div className="stage-header">
            <div className="room-meta">
              <span className="field-label">Sala:</span>
              <span className="room-code-badge">{activeRoomCode}</span>
              <button className="btn btn-secondary" onClick={() => void handleCopyCode()}>
                {copied ? 'Copiado!' : 'Copiar Código'}
              </button>
              <span className="status-pill">{peers.length + 1} na sala</span>
              <span className="status-pill">{activeTiles.length} transmitindo</span>
              {hiddenTiles.length > 0 && (
                <span className="status-pill">
                  {hiddenTiles.length} {hiddenTiles.length === 1 ? 'oculta' : 'ocultas'}
                </span>
              )}
              {isLocalStreaming && activeAudioLabel && (
                <span className="status-pill" title={activeAudioLabel}>
                  {activeAudioLabel}
                </span>
              )}
            </div>

            <div className="stage-controls">
              {!isLocalStreaming ? (
                <button
                  className="btn btn-primary"
                  disabled={!isSignalingConnected}
                  title={
                    !isSignalingConnected
                      ? 'Aguardando reconexão com o servidor de sinalização'
                      : undefined
                  }
                  onClick={() => {
                    setError(null);
                    pickerIntentRef.current = 'in-room-stream';
                    setPickerOpen(true);
                  }}
                >
                  Transmitir Tela
                </button>
              ) : (
                <>
                  <button
                    className="btn btn-secondary"
                    disabled={!isSignalingConnected}
                    title={
                      !isSignalingConnected
                        ? 'Aguardando reconexão com o servidor de sinalização'
                        : undefined
                    }
                    onClick={() => {
                      setError(null);
                      pickerIntentRef.current = 'in-room-stream';
                      setPickerOpen(true);
                    }}
                  >
                    Trocar Tela / Áudio
                  </button>
                  <button className="btn btn-secondary" onClick={() => void handleStopLocalStream()}>
                    Parar Transmissão
                  </button>
                </>
              )}
              <button className="btn btn-danger" onClick={() => void handleLeaveRoom()}>
                Sair da Sala
              </button>
            </div>
          </div>

          <div className="participants-bar">
            <span className="field-label">Participantes:</span>
            {(() => {
              const localHidden = isLocalStreaming && isStreamHidden(hiddenStreamIds, 'local');
              return (
                <span
                  key={localPeerId || 'local-chip'}
                  className={`participant-chip ${isLocalStreaming ? 'streaming' : ''} ${localHidden ? 'hidden-stream' : ''}`}
                >
                  <span className={isLocalStreaming ? 'live-dot' : 'idle-dot'} />
                  <span
                    className="participant-name"
                    title={`${localDisplayName || 'Você'} (Você)`}
                  >
                    {localDisplayName || 'Você'} (Você)
                  </span>
                  {isLocalStreaming && (
                    <button
                      type="button"
                      className={`participant-toggle ${localHidden ? 'is-hidden' : ''}`}
                      onClick={() =>
                        localHidden ? handleShowStream('local') : handleHideStream('local')
                      }
                    >
                      {localHidden ? 'Ver tela' : 'Ocultar'}
                    </button>
                  )}
                </span>
              );
            })()}
            {peers.map((peer) => {
              const peerHasStream = peer.isStreaming || Boolean(remoteStreams[peer.peerId]);
              const peerHidden = peerHasStream && isStreamHidden(hiddenStreamIds, peer.peerId);
              return (
                <span
                  key={peer.peerId}
                  className={`participant-chip ${peer.isStreaming ? 'streaming' : ''} ${peerHidden ? 'hidden-stream' : ''}`}
                >
                  <span className={peer.isStreaming ? 'live-dot' : 'idle-dot'} />
                  <span className="participant-name" title={peer.displayName}>
                    {peer.displayName}
                  </span>
                  {peerHasStream && (
                    <button
                      type="button"
                      className={`participant-toggle ${peerHidden ? 'is-hidden' : ''}`}
                      onClick={() =>
                        peerHidden ? handleShowStream(peer.peerId) : handleHideStream(peer.peerId)
                      }
                    >
                      {peerHidden ? 'Ver tela' : 'Ocultar'}
                    </button>
                  )}
                </span>
              );
            })}
            {hiddenTiles.length > 0 && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={handleShowAllStreams}
              >
                Mostrar todas
              </button>
            )}
          </div>

          {activeTiles.length === 0 ? (
            <div className="empty-stage">
              <p>Ninguém está transmitindo no momento.</p>
              <button
                className="btn btn-primary"
                onClick={() => {
                  setError(null);
                  pickerIntentRef.current = 'in-room-stream';
                  setPickerOpen(true);
                }}
              >
                Transmitir Tela
              </button>
            </div>
          ) : visibleTiles.length === 0 ? (
            <div className="empty-stage">
              <p>
                {hiddenTiles.length === 1
                  ? 'A transmissão ativa está oculta para você.'
                  : `Todas as ${hiddenTiles.length} transmissões ativas estão ocultas para você.`}
              </p>
              <div className="empty-stage-actions">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={handleShowAllStreams}
                >
                  Mostrar todas as transmissões
                </button>
                {!isLocalStreaming && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      setError(null);
                      pickerIntentRef.current = 'in-room-stream';
                      setPickerOpen(true);
                    }}
                  >
                    Transmitir Tela
                  </button>
                )}
              </div>
            </div>
          ) : (
            <div className={`streams-grid ${gridCountClass} ${hasFocus ? 'has-focus' : ''}`}>
              {visibleTiles.map((tile) => {
                const audioSetting = resolvePeerAudioSetting(
                  peerAudioSettings,
                  savedPeerAudioSettings,
                  tile.id,
                  tile.isLocal ? undefined : tile.label,
                );
                return (
                  <StreamTile
                    key={tile.id}
                    id={tile.id}
                    label={tile.label}
                    stream={tile.stream}
                    isLocal={tile.isLocal}
                    isFocused={focusedStreamId === tile.id}
                    canFocus={visibleTiles.length > 1}
                    volume={audioSetting.volume}
                    muted={audioSetting.muted}
                    audioBadge={tile.audioBadge}
                    statusText={tile.statusText}
                    onVolumeChange={tile.isLocal ? undefined : handleTileVolumeChange}
                    onToggleMute={tile.isLocal ? undefined : handleTileToggleMute}
                    onToggleFocus={handleTileToggleFocus}
                    onHide={handleHideStream}
                  />
                );
              })}
            </div>
          )}
        </main>
      )}

      <SourcePickerModal
        isOpen={pickerOpen}
        onClose={() => setPickerOpen(false)}
        onConfirm={(selection) => void handleConfirmSource(selection)}
      />
    </div>
  );
}
