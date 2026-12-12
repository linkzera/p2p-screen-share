import { useCallback, useEffect, useRef, useState } from 'react';
import {
  PROTOCOL_VERSION,
  isSupportedProtocolVersion,
  sanitizeDisplayName,
  type ClientMessage,
  type PeerInfo,
} from '@p2p/shared';
import {
  captureMediaStream,
  type CaptureSelection,
  type QualityPreset,
} from '../audio/mediaCapture';
import type { PcmAudioStreamHandle } from '../audio/pcmAudioStream';
import {
  loadSavedPeerAudioSettings,
  removePeerAudioSetting,
  resolvePeerAudioSetting,
  saveSavedPeerAudioSettings,
  setPeerVolume,
  togglePeerMute,
  upsertSavedPeerAudioSetting,
  type PeerAudioSettingsMap,
} from '../audio/peerAudioSettings';
import { logRenderer } from '../log';
import { saveDisplayName } from '../storage/history';
import { RoomPeerManager } from '../webrtc/peerManager';
import { SignalingClient } from '../webrtc/signalingClient';
import { assertValidSignalingUrl } from '../webrtc/signalingUrl';
import { hideStream, showStream, syncRemoteStreamTracks } from '../webrtc/streamVisibility';

function formatAudioLabel(selection: CaptureSelection): string {
  if (selection.audioMode === 'none') return 'Sem áudio';
  if (selection.audioMode === 'system') return 'Áudio: Sistema';
  return `Áudio: ${selection.appName || `App #${selection.appIndex}`}`;
}

export interface ConnectRoomParams {
  signalingUrl: string;
  displayName: string;
  password?: string;
  initialStream: MediaStream | null;
  onConnected: (client: SignalingClient) => void;
}

export interface UseRoomSessionOptions {
  recordSignalingUrl: (url: string) => void;
}

export function useRoomSession(options: UseRoomSessionOptions) {
  const { recordSignalingUrl } = options;

  const [inRoom, setInRoom] = useState(false);
  const [isLocalStreaming, setIsLocalStreaming] = useState(false);
  const [localPeerId, setLocalPeerId] = useState('');
  const [localDisplayName, setLocalDisplayName] = useState('');
  const [activeRoomCode, setActiveRoomCode] = useState('');
  const [connectionState, setConnectionState] = useState<string>('Desconectado');
  const [isSignalingConnected, setIsSignalingConnected] = useState(false);
  const [error, setError] = useState<string | null>(null);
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
  const peersRef = useRef(peers);
  peersRef.current = peers;
  const peerAudioSettingsRef = useRef(peerAudioSettings);
  peerAudioSettingsRef.current = peerAudioSettings;
  const savedPeerAudioSettingsRef = useRef(savedPeerAudioSettings);
  savedPeerAudioSettingsRef.current = savedPeerAudioSettings;
  const hiddenStreamIdsRef = useRef(hiddenStreamIds);
  hiddenStreamIdsRef.current = hiddenStreamIds;

  const audioHandleRef = useRef<PcmAudioStreamHandle | null>(null);
  const signalingRef = useRef<SignalingClient | null>(null);
  const peerManagerRef = useRef<RoomPeerManager | null>(null);
  const activeQualityRef = useRef<QualityPreset>('720p30');
  const passwordRef = useRef<string | undefined>(undefined);
  const connectingRef = useRef(false);

  const setActiveQuality = useCallback((quality: QualityPreset) => {
    activeQualityRef.current = quality;
  }, []);

  const stopLocalMedia = useCallback(async () => {
    // Detach first so intentional track stops are not reported as spontaneous ends.
    peerManagerRef.current?.detachLocalStream(localStreamRef.current);
    if (audioHandleRef.current) {
      try {
        await audioHandleRef.current.stop();
      } catch (err) {
        logRenderer(
          'warn',
          'audio',
          err instanceof Error ? err.message : 'Falha ao parar áudio PCM.',
        );
      }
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
    passwordRef.current = undefined;
    connectingRef.current = false;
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
    hiddenStreamIdsRef.current = [];
    setHiddenStreamIds([]);
    setFocusedStreamId(null);
    setIsSignalingConnected(false);
    isReconnectingRef.current = false;
    setConnectionState('Desconectado');
  }, [stopLocalMedia]);

  useEffect(() => {
    void window.electronAPI
      .setBackgroundThrottling?.(!(inRoom || isLocalStreaming))
      .catch(() => {});
  }, [inRoom, isLocalStreaming]);

  useEffect(() => {
    syncRemoteStreamTracks(remoteStreams, hiddenStreamIds);
  }, [remoteStreams, hiddenStreamIds]);

  const sendReceiverStates = useCallback(
    (hiddenIds: readonly string[], peerList: readonly PeerInfo[] = peersRef.current) => {
      const client = signalingRef.current;
      if (!client?.isConnected()) return;
      for (const peer of peerList) {
        try {
          client.send({
            type: 'receiver-state',
            targetPeerId: peer.peerId,
            streamPeerId: peer.peerId,
            receiving: !hiddenIds.includes(peer.peerId),
          });
        } catch {
          // Signaling may be reconnecting; states are re-sent on rejoin.
        }
      }
    },
    [],
  );

  const handleStopLocalStream = useCallback(async () => {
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
  }, [stopLocalMedia]);

  const stopStreamingRef = useRef(handleStopLocalStream);
  stopStreamingRef.current = handleStopLocalStream;

  const startCaptureWithSelection = useCallback(
    async (selection: CaptureSelection): Promise<MediaStream> => {
      await stopLocalMedia();

      const { stream, audioHandle } = await captureMediaStream(selection, {
        onAudioError: (msg) => {
          logRenderer('error', 'audio', msg);
          setError(`Áudio: ${msg}`);
        },
      });

      audioHandleRef.current = audioHandle;
      localStreamRef.current = stream;
      setLocalStream(stream);
      setActiveAudioLabel(formatAudioLabel(selection));
      return stream;
    },
    [stopLocalMedia],
  );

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
          logRenderer('info', 'webrtc', `conexão ${remotePeerId}: ${state}`);
          setRemoteConnectionStates((prev) => ({ ...prev, [remotePeerId]: state }));
        },
        onError: (peerId, message) => {
          logRenderer('error', 'webrtc', message);
          setError(message);
          void peerId;
        },
        onLocalTrackEnded: () => {
          logRenderer('error', 'capture', 'Trilha de vídeo local encerrada inesperadamente.');
          setError('A tela/janela compartilhada foi encerrada.');
          void stopStreamingRef.current();
        },
      });
    },
    [],
  );

  const connectAndSetupRoom = useCallback(
    async (params: ConnectRoomParams): Promise<void> => {
      if (connectingRef.current || signalingRef.current?.isConnected()) {
        throw new Error('Já existe uma conexão em andamento.');
      }
      const parsedUrl = assertValidSignalingUrl(params.signalingUrl);
      passwordRef.current = params.password?.trim() ? params.password.trim() : undefined;
      connectingRef.current = true;

      try {
        const client = new SignalingClient();
        await client.connect(parsedUrl.url);
        setIsSignalingConnected(true);
        recordSignalingUrl(parsedUrl.url);
        signalingRef.current = client;

        const sanitizedName = sanitizeDisplayName(params.displayName);
        saveDisplayName(window.localStorage, sanitizedName);

        // A legacy server replies without protocolVersion and silently ignores
        // the room password — refuse to pretend the room is protected.
        const rejectLegacyServerWithPassword = (version: number | undefined): boolean => {
          if (!params.password || version !== undefined) return false;
          const message =
            'O servidor de sinalização é antigo e não suporta senha de sala. Atualize o servidor antes de usar senha.';
          logRenderer('error', 'signaling', message);
          setError(message);
          setConnectionState('Servidor incompatível');
          void cleanupSession();
          return true;
        };

        const checkProtocolVersion = (version: number | undefined): boolean => {
          if (isSupportedProtocolVersion(version)) return true;
          const message =
            'O servidor de sinalização usa um protocolo mais novo do que este aplicativo. Atualize o Salinha P2P.';
          logRenderer('error', 'signaling', message);
          setError(message);
          setConnectionState('Protocolo incompatível');
          void cleanupSession();
          return false;
        };

        const safeSendStreamState = (isStreaming: boolean) => {
          try {
            client.send({ type: 'stream-state', isStreaming });
          } catch (err) {
            logRenderer(
              'warn',
              'signaling',
              err instanceof Error ? err.message : 'Falha ao enviar stream-state.',
            );
          }
        };

        client.onMessage((msg) => {
          switch (msg.type) {
            case 'room-created': {
              if (rejectLegacyServerWithPassword(msg.protocolVersion)) break;
              if (!checkProtocolVersion(msg.protocolVersion)) break;
              peerManagerRef.current?.closeAll();
              const manager = createRoomPeerManager(client, msg.peerId);
              peerManagerRef.current = manager;
              setLocalPeerId(msg.peerId);
              setLocalDisplayName(msg.displayName);
              setActiveRoomCode(msg.roomCode);
              setPeers([]);
              setInRoom(true);
              setIsSignalingConnected(true);
              setConnectionState('Na sala (P2P)');

              if (params.initialStream) {
                manager.setLocalStream(params.initialStream, activeQualityRef.current);
                setIsLocalStreaming(true);
                safeSendStreamState(true);
              } else {
                setIsLocalStreaming(false);
              }
              break;
            }
            case 'room-joined': {
              if (rejectLegacyServerWithPassword(msg.protocolVersion)) break;
              if (!checkProtocolVersion(msg.protocolVersion)) break;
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
              const nextHidden = hiddenStreamIdsRef.current.filter(
                (id) => id === 'local' || peerIdSet.has(id),
              );
              hiddenStreamIdsRef.current = nextHidden;
              setHiddenStreamIds(nextHidden);
              setInRoom(true);
              setIsSignalingConnected(true);
              isReconnectingRef.current = false;
              setError(null);
              setConnectionState('Na sala (P2P)');
              sendReceiverStates(nextHidden, msg.peers);

              const activeLocalStream = localStreamRef.current;
              const hasLiveLocalStream =
                isLocalStreamingRef.current &&
                activeLocalStream !== null &&
                activeLocalStream.getTracks().some((t) => t.readyState === 'live');
              if (hasLiveLocalStream) {
                manager.setLocalStream(activeLocalStream, activeQualityRef.current);
                setIsLocalStreaming(true);
                safeSendStreamState(true);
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
              setHiddenStreamIds((prev) => {
                const next = showStream(prev, msg.peerId);
                hiddenStreamIdsRef.current = next;
                return next;
              });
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
            case 'receiver-state': {
              peerManagerRef.current?.handleReceiverState(
                msg.fromPeerId,
                msg.streamPeerId,
                msg.receiving,
              );
              break;
            }
            case 'offer':
              void peerManagerRef.current
                ?.handleOffer(msg.fromPeerId, msg.streamPeerId, msg.sdp)
                .catch(() => {});
              break;
            case 'answer':
              void peerManagerRef.current
                ?.handleAnswer(msg.fromPeerId, msg.streamPeerId, msg.sdp)
                .catch(() => {});
              break;
            case 'ice-candidate':
              void peerManagerRef.current
                ?.handleIceCandidate(msg.fromPeerId, msg.streamPeerId, msg.candidate)
                .catch(() => {});
              break;
            case 'error': {
              logRenderer('warn', 'signaling', `${msg.code}: ${msg.message}`);
              setError(msg.message);
              if (!inRoomRef.current) {
                void cleanupSession();
              }
              break;
            }
          }
        });

        client.onClose(() => {
          logRenderer('warn', 'signaling', 'Conexão de sinalização fechada.');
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
            const rejoin: ClientMessage = {
              type: 'join-room',
              roomCode: activeRoomCodeRef.current,
              ...(name ? { displayName: name } : {}),
              ...(passwordRef.current ? { password: passwordRef.current } : {}),
              protocolVersion: PROTOCOL_VERSION,
            };
            try {
              client.send(rejoin);
            } catch {
              // Ignore transient send error; close/reconnect handlers will retry if needed
            }
            return;
          }
          setIsSignalingConnected(true);
        });

        params.onConnected(client);
      } finally {
        connectingRef.current = false;
      }
    },
    [cleanupSession, createRoomPeerManager, recordSignalingUrl, sendReceiverStates],
  );

  const handleLeaveRoom = useCallback(async () => {
    try {
      signalingRef.current?.send({ type: 'leave-room' });
    } catch {
      // Ignore if signaling is already closed
    }
    await cleanupSession();
  }, [cleanupSession]);

  const handleHideStream = useCallback(
    (streamId: string) => {
      const next = hideStream(hiddenStreamIdsRef.current, streamId);
      hiddenStreamIdsRef.current = next;
      setHiddenStreamIds(next);
      setFocusedStreamId((prev) => (prev === streamId ? null : prev));
      if (streamId !== 'local') sendReceiverStates(next);
    },
    [sendReceiverStates],
  );

  const handleShowStream = useCallback(
    (streamId: string) => {
      const next = showStream(hiddenStreamIdsRef.current, streamId);
      hiddenStreamIdsRef.current = next;
      setHiddenStreamIds(next);
      if (streamId !== 'local') sendReceiverStates(next);
    },
    [sendReceiverStates],
  );

  const handleShowAllStreams = useCallback(() => {
    hiddenStreamIdsRef.current = [];
    setHiddenStreamIds([]);
    sendReceiverStates([]);
  }, [sendReceiverStates]);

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

  return {
    inRoom,
    isLocalStreaming,
    localPeerId,
    localDisplayName,
    activeRoomCode,
    connectionState,
    isSignalingConnected,
    error,
    setError,
    activeAudioLabel,
    localStream,
    peers,
    remoteStreams,
    remoteConnectionStates,
    peerAudioSettings,
    savedPeerAudioSettings,
    hiddenStreamIds,
    focusedStreamId,
    setFocusedStreamId,
    signalingRef,
    peerManagerRef,
    isLocalStreamingRef,
    setActiveQuality,
    stopLocalMedia,
    cleanupSession,
    startCaptureWithSelection,
    connectAndSetupRoom,
    handleStopLocalStream,
    handleLeaveRoom,
    handleHideStream,
    handleShowStream,
    handleShowAllStreams,
    handleTileVolumeChange,
    handleTileToggleMute,
    handleTileToggleFocus,
  };
}
