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
  clampVolume,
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
import { RoomPeerManager, type InboundVideoStats } from '../webrtc/peerManager';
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
  /** Open the source picker once the server accepts the join (see App). */
  autoStream?: boolean;
  onJoined?: () => void;
}

export interface ReconnectInfo {
  attempt: number;
  delayMs: number;
}

export interface UseRoomSessionOptions {
  recordSignalingUrl: (url: string) => void;
}

/**
 * Paridade com o desktop Rust (`AUTO_REJOIN_MAX_ATTEMPTS` em
 * rust/crates/salinha-desktop/src/session/signaling_loop.rs): após esta
 * quantidade de tentativas contíguas de reconexão, o app desiste de reentrar
 * sozinho na sala. Sem esse limite, uma queda longa (sono do notebook, restart
 * do servidor) faz o cliente ressuscitar a sala pelo código e manter o
 * usuário "preso" nela sem nenhuma ação sua.
 */
export const AUTO_REJOIN_MAX_ATTEMPTS = 10;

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
  const [outboundConnectionStates, setOutboundConnectionStates] = useState<Record<string, string>>(
    {},
  );
  const [remotePausedBy, setRemotePausedBy] = useState<Record<string, boolean>>({});
  const [inboundStats, setInboundStats] = useState<Record<string, InboundVideoStats>>({});
  const [reconnectInfo, setReconnectInfo] = useState<ReconnectInfo | null>(null);

  const inRoomRef = useRef(inRoom);
  inRoomRef.current = inRoom;
  const activeRoomCodeRef = useRef(activeRoomCode);
  activeRoomCodeRef.current = activeRoomCode;
  const localDisplayNameRef = useRef(localDisplayName);
  localDisplayNameRef.current = localDisplayName;
  const isReconnectingRef = useRef(false);
  const isLocalStreamingRef = useRef(isLocalStreaming);
  isLocalStreamingRef.current = isLocalStreaming;

  const updateIsLocalStreaming = useCallback((streaming: boolean) => {
    isLocalStreamingRef.current = streaming;
    setIsLocalStreaming(streaming);
  }, []);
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
  const [activeQuality, setActiveQualityState] = useState<QualityPreset>('720p30');
  const passwordRef = useRef<string | undefined>(undefined);
  const connectingRef = useRef(false);

  const setActiveQuality = useCallback((quality: QualityPreset) => {
    activeQualityRef.current = quality;
    setActiveQualityState(quality);
  }, []);

  const getEffectiveOutboundEncoding = useCallback(() => {
    return peerManagerRef.current?.getEffectiveOutboundEncoding();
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
    updateIsLocalStreaming(false);
    setLocalPeerId('');
    setLocalDisplayName('');
    setActiveRoomCode('');
    setPeers([]);
    setRemoteStreams({});
    setRemoteConnectionStates({});
    setPeerAudioSettings({});
    setOutboundConnectionStates({});
    setRemotePausedBy({});
    setInboundStats({});
    setReconnectInfo(null);
    hiddenStreamIdsRef.current = [];
    setHiddenStreamIds([]);
    setFocusedStreamId(null);
    setIsSignalingConnected(false);
    isReconnectingRef.current = false;
    setConnectionState('Desconectado');
  }, [stopLocalMedia, updateIsLocalStreaming]);

  useEffect(() => {
    void window.electronAPI
      .setBackgroundThrottling?.(!(inRoom || isLocalStreaming))
      .catch(() => {});
  }, [inRoom, isLocalStreaming]);

  useEffect(() => {
    syncRemoteStreamTracks(remoteStreams, hiddenStreamIds);
  }, [remoteStreams, hiddenStreamIds]);

  // Inbound video stats polling (local getStats snapshots, no network cost).
  useEffect(() => {
    if (!inRoom) return;
    const timer = setInterval(() => {
      if (typeof document !== 'undefined' && document.hidden) return;
      const manager = peerManagerRef.current;
      if (!manager) return;
      void manager
        .collectInboundVideoStats()
        .then((stats) => {
          setInboundStats((prev) => {
            let changed = false;
            for (const [peerId, next] of Object.entries(stats)) {
              const cur = prev[peerId];
              if (
                !cur ||
                cur.kbps !== next.kbps ||
                cur.fps !== next.fps ||
                cur.width !== next.width ||
                cur.height !== next.height ||
                cur.lossPct !== next.lossPct ||
                cur.jitterMs !== next.jitterMs
              ) {
                changed = true;
                break;
              }
            }
            return changed ? { ...prev, ...stats } : prev;
          });
        })
        .catch(() => {});
    }, 3000);
    return () => clearInterval(timer);
  }, [inRoom]);

  // Keepalive de sinalização: provedores free-tier (ex.: Render) derrubam o
  // serviço após ~15 min sem mensagens de dados de entrada; ping/pong de
  // controle do WebSocket não contam. Reenviar o stream-state atual (o
  // servidor ignora se não mudou) mantém a conexão viva enquanto na sala.
  useEffect(() => {
    if (!inRoom) return;
    const timer = setInterval(() => {
      const client = signalingRef.current;
      if (!client?.isConnected()) return;
      try {
        client.send({ type: 'stream-state', isStreaming: isLocalStreamingRef.current });
      } catch {
        // Signaling may be reconnecting; state is re-sent on rejoin.
      }
    }, 240_000);
    return () => clearInterval(timer);
  }, [inRoom]);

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
    setOutboundConnectionStates({});
    await stopLocalMedia();
    updateIsLocalStreaming(false);
    setHiddenStreamIds((prev) => showStream(prev, 'local'));
    setFocusedStreamId((prev) => (prev === 'local' ? null : prev));
    try {
      signalingRef.current?.send({ type: 'stream-state', isStreaming: false });
    } catch {
      // Ignore if signaling is closed
    }
  }, [stopLocalMedia, updateIsLocalStreaming]);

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
          setRemoteStreams((prev) =>
            prev[remotePeerId] === stream ? prev : { ...prev, [remotePeerId]: stream },
          );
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
          setRemoteConnectionStates((prev) =>
            prev[remotePeerId] === state ? prev : { ...prev, [remotePeerId]: state },
          );
        },
        onOutboundStateChange: (peerId, state) => {
          if (state === 'closed') return;
          setOutboundConnectionStates((prev) =>
            prev[peerId] === state ? prev : { ...prev, [peerId]: state },
          );
        },
        onReceiverPausedChange: (peerId, receiving) => {
          setRemotePausedBy((prev) => {
            if (receiving) {
              if (!(peerId in prev)) return prev;
              const { [peerId]: _, ...rest } = prev;
              return rest;
            }
            return prev[peerId] ? prev : { ...prev, [peerId]: true };
          });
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

        let autoStreamFired = false;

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
                updateIsLocalStreaming(true);
                safeSendStreamState(true);
              } else {
                updateIsLocalStreaming(false);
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
              setOutboundConnectionStates({});
              setRemotePausedBy({});
              setInboundStats({});
              setFocusedStreamId(null);
              setReconnectInfo(null);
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
              if (params.autoStream && !autoStreamFired) {
                autoStreamFired = true;
                params.onJoined?.();
              }

              const activeLocalStream = localStreamRef.current;
              const videoTracks = activeLocalStream?.getVideoTracks() ?? [];
              const hasLiveLocalStream =
                isLocalStreamingRef.current &&
                activeLocalStream !== null &&
                (videoTracks.length > 0
                  ? videoTracks.some((t) => t.readyState === 'live')
                  : activeLocalStream.getTracks().some((t) => t.readyState === 'live'));
              if (hasLiveLocalStream) {
                manager.setLocalStream(activeLocalStream, activeQualityRef.current);
                updateIsLocalStreaming(true);
                safeSendStreamState(true);
              } else {
                updateIsLocalStreaming(false);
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
              setOutboundConnectionStates((prev) => {
                if (!(msg.peerId in prev)) return prev;
                const { [msg.peerId]: _, ...rest } = prev;
                return rest;
              });
              setRemotePausedBy((prev) => {
                if (!(msg.peerId in prev)) return prev;
                const { [msg.peerId]: _, ...rest } = prev;
                return rest;
              });
              setInboundStats((prev) => {
                if (!(msg.peerId in prev)) return prev;
                const { [msg.peerId]: _, ...rest } = prev;
                return rest;
              });
              setHiddenStreamIds((prev) => {
                const next = showStream(prev, msg.peerId);
                hiddenStreamIdsRef.current = next;
                return next;
              });
              peerManagerRef.current?.handlePeerLeft(msg.peerId);
              break;
            }
            case 'peer-stream-state': {
              setPeers((prev) => {
                let changed = false;
                const next = prev.map((p) => {
                  if (p.peerId === msg.peerId && p.isStreaming !== msg.isStreaming) {
                    changed = true;
                    return { ...p, isStreaming: msg.isStreaming };
                  }
                  return p;
                });
                return changed ? next : prev;
              });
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
              const terminalInRoomCodes = new Set([
                'ROOM_ENDED',
                'INVALID_PASSWORD',
                'ROOM_FULL',
                'SERVER_FULL',
                'UNSUPPORTED_PROTOCOL',
                'INVALID_ROOM_CODE',
              ]);
              if (terminalInRoomCodes.has(msg.code) || !inRoomRef.current) {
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

        client.onReconnecting((attempt, delayMs) => {
          if (
            inRoomRef.current &&
            activeRoomCodeRef.current &&
            attempt > AUTO_REJOIN_MAX_ATTEMPTS
          ) {
            // Queda longa demais: para de reentrar sozinho. O usuário volta ao
            // lobby e só reentra se quiser (a sala pode ser recriada pelo
            // código ao entrar de novo — comportamento do código fixo).
            logRenderer(
              'warn',
              'signaling',
              `Desistindo da reentrada automática na sala após ${attempt - 1} tentativas.`,
            );
            setError('Conexão com a sala perdida. Entre novamente quando quiser.');
            void cleanupSession();
            return;
          }
          isReconnectingRef.current = true;
          setReconnectInfo({ attempt, delayMs });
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
          setReconnectInfo(null);
          setIsSignalingConnected(true);
        });

        params.onConnected(client);
      } finally {
        connectingRef.current = false;
      }
    },
    [
      cleanupSession,
      createRoomPeerManager,
      recordSignalingUrl,
      sendReceiverStates,
      updateIsLocalStreaming,
    ],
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
    const clamped = clampVolume(volume);
    const nextMuted = clamped > 0 ? false : current.muted;
    if (current.volume === clamped && current.muted === nextMuted) return;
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
    outboundConnectionStates,
    remotePausedBy,
    inboundStats,
    reconnectInfo,
    activeQuality,
    getEffectiveOutboundEncoding,
    hiddenStreamIds,
    focusedStreamId,
    setFocusedStreamId,
    signalingRef,
    peerManagerRef,
    isLocalStreamingRef,
    setIsLocalStreaming: updateIsLocalStreaming,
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
