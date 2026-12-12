import { useCallback, useEffect, useRef, useState } from 'react';
import { normalizeRoomCode, isValidRoomCode } from '@p2p/shared';
import { captureMediaStream, type CaptureSelection } from './audio/mediaCapture';
import type { PcmAudioStreamHandle } from './audio/pcmAudioStream';
import { SourcePickerModal } from './components/SourcePickerModal';
import { BroadcasterPeerManager, ViewerPeerManager } from './webrtc/peerManager';
import { SignalingClient } from './webrtc/signalingClient';
import type { UpdateStatus } from '../../main/updater';
import {
  MAX_ROOM_HISTORY,
  MAX_SIGNALING_HISTORY,
  ROOM_CODES_KEY,
  SIGNALING_URLS_KEY,
  addToHistory,
  clearHistory,
  loadHistory,
  saveHistory,
} from './storage/history';

type AppRole = 'lobby' | 'broadcaster' | 'viewer';

function formatAudioLabel(selection: CaptureSelection): string {
  if (selection.audioMode === 'none') return 'Sem áudio';
  if (selection.audioMode === 'system') return 'Áudio: Sistema';
  return `Áudio: ${selection.appName || `App #${selection.appIndex}`}`;
}

export function App() {
  const [role, setRole] = useState<AppRole>('lobby');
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
  const [roomCodeInput, setRoomCodeInput] = useState('');
  const [activeRoomCode, setActiveRoomCode] = useState('');
  const [viewerCount, setViewerCount] = useState(0);
  const [connectionState, setConnectionState] = useState<string>('Desconectado');
  const [error, setError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const [viewerVolume, setViewerVolume] = useState(1);
  const [viewerMuted, setViewerMuted] = useState(false);
  const [activeAudioLabel, setActiveAudioLabel] = useState<string>('');
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus>({ state: 'idle' });

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const roleRef = useRef<AppRole>(role);
  roleRef.current = role;
  const viewerVolumeRef = useRef<number>(viewerVolume);
  viewerVolumeRef.current = viewerVolume;
  const viewerMutedRef = useRef<boolean>(viewerMuted);
  viewerMutedRef.current = viewerMuted;
  const signalingRef = useRef<SignalingClient | null>(null);
  const broadcasterRef = useRef<BroadcasterPeerManager | null>(null);
  const viewerRef = useRef<ViewerPeerManager | null>(null);
  const localStreamRef = useRef<MediaStream | null>(null);
  const remoteStreamRef = useRef<MediaStream | null>(null);
  const audioHandleRef = useRef<PcmAudioStreamHandle | null>(null);

  const attachVideoStream = useCallback(
    (stream: MediaStream | null, targetRole: AppRole) => {
      const videoEl = videoRef.current;
      if (!videoEl) return;

      if (videoEl.srcObject !== stream) {
        videoEl.srcObject = stream;
      }

      if (targetRole === 'viewer') {
        videoEl.volume = viewerVolumeRef.current;
        videoEl.muted = viewerMutedRef.current;
      } else if (targetRole === 'broadcaster') {
        videoEl.muted = true;
      }

      if (stream) {
        void videoEl.play().catch(() => {});
      }
    },
    [],
  );

  const handleVideoRef = useCallback(
    (el: HTMLVideoElement | null) => {
      videoRef.current = el;
      if (!el) return;
      if (roleRef.current === 'broadcaster' && localStreamRef.current) {
        attachVideoStream(localStreamRef.current, 'broadcaster');
      } else if (roleRef.current === 'viewer' && remoteStreamRef.current) {
        attachVideoStream(remoteStreamRef.current, 'viewer');
      }
    },
    [attachVideoStream],
  );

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
    if (videoRef.current) {
      videoRef.current.srcObject = null;
    }
  }, []);

  const cleanupSession = useCallback(async () => {
    broadcasterRef.current?.closeAll();
    broadcasterRef.current = null;
    viewerRef.current?.close();
    viewerRef.current = null;
    signalingRef.current?.disconnect();
    signalingRef.current = null;
    remoteStreamRef.current = null;
    await stopLocalMedia();
    setRole('lobby');
    setActiveRoomCode('');
    setActiveAudioLabel('');
    setViewerCount(0);
    setConnectionState('Desconectado');
  }, [stopLocalMedia]);

  useEffect(() => {
    const unsubscribe = window.electronAPI.onUpdateStatus((status) => {
      setUpdateStatus(status);
    });
    return () => {
      unsubscribe();
      void cleanupSession();
    };
  }, [cleanupSession]);

  useEffect(() => {
    if (videoRef.current && role === 'viewer') {
      videoRef.current.volume = viewerVolume;
      videoRef.current.muted = viewerMuted;
    }
  }, [viewerVolume, viewerMuted, role]);

  useEffect(() => {
    if (role === 'broadcaster' && localStreamRef.current) {
      attachVideoStream(localStreamRef.current, 'broadcaster');
    } else if (role === 'viewer' && remoteStreamRef.current) {
      attachVideoStream(remoteStreamRef.current, 'viewer');
    }
  }, [role, attachVideoStream]);

  const startCaptureWithSelection = async (selection: CaptureSelection): Promise<MediaStream> => {
    await stopLocalMedia();

    const { stream, audioHandle } = await captureMediaStream(selection, {
      onAudioError: (msg) => setError(`Áudio: ${msg}`),
    });

    audioHandleRef.current = audioHandle;
    localStreamRef.current = stream;
    setActiveAudioLabel(formatAudioLabel(selection));
    attachVideoStream(stream, 'broadcaster');
    return stream;
  };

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

  const handleConfirmSource = async (selection: CaptureSelection) => {
    setPickerOpen(false);
    setError(null);

    try {
      if (role === 'broadcaster' && broadcasterRef.current) {
        const stream = await startCaptureWithSelection(selection);
        broadcasterRef.current.setStream(stream);
        return;
      }

      const trimmedUrl = signalingUrl.trim();
      const client = new SignalingClient();
      await client.connect(trimmedUrl);
      recordSignalingUrl(trimmedUrl);
      signalingRef.current = client;

      const manager = new BroadcasterPeerManager(client, setViewerCount);
      broadcasterRef.current = manager;

      const stream = await startCaptureWithSelection(selection);
      manager.setStream(stream);

      client.onMessage((msg) => {
        switch (msg.type) {
          case 'room-created':
            setActiveRoomCode(msg.roomCode);
            setRole('broadcaster');
            setConnectionState('Transmitindo (P2P)');
            break;
          case 'peer-joined':
            void manager.handlePeerJoined(msg.peerId);
            break;
          case 'answer':
            void manager.handleAnswer(msg.fromPeerId, msg.sdp);
            break;
          case 'ice-candidate':
            void manager.handleIceCandidate(msg.fromPeerId, msg.candidate);
            break;
          case 'peer-left':
            manager.handlePeerLeft(msg.peerId);
            break;
          case 'error':
            setError(msg.message);
            break;
        }
      });

      client.onClose(() => {
        setConnectionState('Sinalização desconectada');
      });

      client.send({ type: 'create-room' });
    } catch (err) {
      await cleanupSession();
      setError(err instanceof Error ? err.message : 'Erro ao iniciar transmissão.');
    }
  };

  const handleJoinRoom = async () => {
    setError(null);
    const code = normalizeRoomCode(roomCodeInput);
    if (!isValidRoomCode(code)) {
      setError('Código de sala inválido. Use 6 letras/números (ex.: A1B2C3).');
      return;
    }

    try {
      const trimmedUrl = signalingUrl.trim();
      const client = new SignalingClient();
      await client.connect(trimmedUrl);
      recordSignalingUrl(trimmedUrl);
      recordRoomCode(code);
      signalingRef.current = client;

      client.onMessage((msg) => {
        switch (msg.type) {
          case 'room-joined': {
            setActiveRoomCode(msg.roomCode);
            setRole('viewer');
            setConnectionState('Conectando ao transmissor...');
            const viewer = new ViewerPeerManager(
              client,
              msg.broadcasterId,
              (remoteStream) => {
                remoteStreamRef.current = remoteStream;
                attachVideoStream(remoteStream, 'viewer');
              },
              (state) => {
                setConnectionState(`WebRTC: ${state}`);
              },
            );
            viewerRef.current = viewer;
            break;
          }
          case 'offer':
            void viewerRef.current?.handleOffer(msg.sdp);
            break;
          case 'ice-candidate':
            void viewerRef.current?.handleIceCandidate(msg.candidate);
            break;
          case 'broadcaster-left':
            void cleanupSession();
            setError('O transmissor encerrou a sala.');
            break;
          case 'error':
            setError(msg.message);
            break;
        }
      });

      client.onClose(() => {
        setConnectionState('Sinalização desconectada');
      });

      client.send({ type: 'join-room', roomCode: code });
    } catch (err) {
      await cleanupSession();
      setError(err instanceof Error ? err.message : 'Erro ao entrar na sala.');
    }
  };

  const handleCopyCode = async () => {
    if (!activeRoomCode) return;
    await navigator.clipboard.writeText(activeRoomCode);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <span className="brand-dot" />
          <span>Salinha P2P</span>
        </div>
        <div className={`status-pill ${role !== 'lobby' ? 'connected' : ''}`}>
          {connectionState}
        </div>
      </header>

      {(updateStatus.state === 'downloading' || updateStatus.state === 'downloaded') && (
        <div className="update-banner">
          {updateStatus.state === 'downloading' ? (
            <span>Baixando atualização... {updateStatus.percent}%</span>
          ) : (
            <>
              <span>Nova versão {updateStatus.version} pronta para instalar.</span>
              <button
                className="btn btn-primary"
                style={{ padding: '6px 12px', fontSize: 13 }}
                onClick={() => void window.electronAPI.installUpdate()}
              >
                Reiniciar e Atualizar
              </button>
            </>
          )}
        </div>
      )}

      {error && (
        <div style={{ padding: '12px 20px 0' }}>
          <div className="error-banner">{error}</div>
        </div>
      )}

      {role === 'lobby' ? (
        <main className="lobby-container">
          <div className="lobby-card">
            <div>
              <h1>Transmissão de Tela P2P</h1>
              <p className="lobby-subtitle">
                Compartilhe uma janela com áudio isolado ou o monitor inteiro com conexão
                direta WebRTC entre participantes.
              </p>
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

            <div className="actions-grid">
              <div className="action-box">
                <h2>Transmitir Tela</h2>
                <p>Escolha monitor ou janela + áudio isolado por app e gere um código de sala.</p>
                <button
                  className="btn btn-primary"
                  onClick={() => {
                    setError(null);
                    setPickerOpen(true);
                  }}
                >
                  Criar Sala
                </button>
              </div>

              <div className="action-box">
                <h2>Assistir Sala</h2>
                <p>Digite o código de 6 caracteres compartilhado pelo transmissor.</p>
                <input
                  className="input"
                  value={roomCodeInput}
                  onChange={(e) => setRoomCodeInput(e.target.value.toUpperCase())}
                  placeholder="Ex: K7M9P2"
                  maxLength={6}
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
              {role === 'broadcaster' && (
                <>
                  <span className="status-pill">{viewerCount} espectador(es)</span>
                  {activeAudioLabel && <span className="status-pill">{activeAudioLabel}</span>}
                </>
              )}
            </div>

            <div className="stage-controls">
              {role === 'broadcaster' && (
                <button className="btn btn-secondary" onClick={() => setPickerOpen(true)}>
                  Trocar Tela / Áudio
                </button>
              )}
              <button className="btn btn-danger" onClick={() => void cleanupSession()}>
                {role === 'broadcaster' ? 'Encerrar Transmissão' : 'Sair da Sala'}
              </button>
            </div>
          </div>

          <div className="video-wrapper">
            <video
              ref={handleVideoRef}
              autoPlay
              playsInline
              muted={role === 'broadcaster' || viewerMuted}
            />
          </div>

          {role === 'viewer' && (
            <div className="viewer-audio-bar">
              <button
                className="btn btn-secondary"
                onClick={() => setViewerMuted((m) => !m)}
              >
                {viewerMuted ? 'Ativar Áudio' : 'Silenciar'}
              </button>
              <label className="field-label" htmlFor="volume-slider">
                Volume
              </label>
              <input
                id="volume-slider"
                type="range"
                min={0}
                max={1}
                step={0.05}
                value={viewerVolume}
                onChange={(e) => setViewerVolume(Number(e.target.value))}
              />
              <button
                className="btn btn-secondary"
                style={{ marginLeft: 'auto' }}
                onClick={() => void videoRef.current?.requestFullscreen()}
              >
                Tela Cheia
              </button>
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
