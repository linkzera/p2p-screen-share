import { useCallback, useMemo, useRef, useState } from 'react';
import {
  MAX_DISPLAY_NAME_LENGTH,
  MAX_ROOM_CODE_LENGTH,
  MAX_ROOM_PASSWORD_LENGTH,
  MIN_ROOM_CODE_LENGTH,
  MIN_ROOM_PASSWORD_LENGTH,
  PROTOCOL_VERSION,
  isValidRoomCode,
  normalizeRoomCode,
  sanitizeDisplayName,
} from '@p2p/shared';
import type { CaptureSelection } from './audio/mediaCapture';
import { resolvePeerAudioSetting } from './audio/peerAudioSettings';
import { copyTextToClipboard } from './clipboard';
import { SourcePickerModal } from './components/SourcePickerModal';
import { StreamTile } from './components/StreamTile';
import { UpdateBanner } from './components/UpdateBanner';
import { useRoomSession } from './hooks/useRoomSession';
import { useUpdateStatus } from './hooks/useUpdateStatus';
import { buildDiagnosticsText, logRenderer } from './log';
import {
  MAX_ROOM_HISTORY,
  MAX_SIGNALING_HISTORY,
  ROOM_CODES_KEY,
  SIGNALING_URLS_KEY,
  addToHistory,
  clearHistory,
  loadDisplayName,
  loadHistory,
  resolveInitialSignalingUrl,
  saveHistory,
} from './storage/history';
import { isStreamHidden, partitionStreamsByVisibility } from './webrtc/streamVisibility';
import { parseSignalingUrl } from './webrtc/signalingUrl';

type PickerIntent = 'create-and-stream' | 'in-room-stream';

export function App() {
  const recordSignalingUrl = useCallback((url: string) => {
    setSignalingHistory((prev) => {
      const next = addToHistory(prev, url, MAX_SIGNALING_HISTORY);
      saveHistory(window.localStorage, SIGNALING_URLS_KEY, next);
      return next;
    });
  }, []);

  const session = useRoomSession({ recordSignalingUrl });
  const {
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
  } = session;

  const {
    updateStatus,
    appVersion,
    installingUpdate,
    checkForUpdates,
    installUpdate,
    dismissUpdate,
  } = useUpdateStatus(session.cleanupSession);

  const [displayNameInput, setDisplayNameInput] = useState(() =>
    loadDisplayName(window.localStorage),
  );
  const [signalingHistory, setSignalingHistory] = useState<string[]>(() =>
    loadHistory(window.localStorage, SIGNALING_URLS_KEY),
  );
  const [roomHistory, setRoomHistory] = useState<string[]>(() =>
    loadHistory(window.localStorage, ROOM_CODES_KEY),
  );
  const [signalingUrl, setSignalingUrl] = useState(() =>
    resolveInitialSignalingUrl(
      loadHistory(window.localStorage, SIGNALING_URLS_KEY),
      import.meta.env.VITE_SIGNALING_URL,
    ),
  );
  const [roomCodeInput, setRoomCodeInput] = useState(() => {
    const saved = loadHistory(window.localStorage, ROOM_CODES_KEY);
    return saved[0] || '';
  });
  const [roomPasswordInput, setRoomPasswordInput] = useState('');
  const [pickerOpen, setPickerOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const [copiedDiagnostics, setCopiedDiagnostics] = useState(false);
  const [isConnecting, setIsConnecting] = useState(false);

  const pickerIntentRef = useRef<PickerIntent>('create-and-stream');

  const recordRoomCode = useCallback((code: string) => {
    setRoomHistory((prev) => {
      const next = addToHistory(prev, code, MAX_ROOM_HISTORY);
      saveHistory(window.localStorage, ROOM_CODES_KEY, next);
      return next;
    });
  }, []);

  /** Returns trimmed password, undefined when empty, or null when invalid (error already set). */
  const validatedRoomPassword = (): string | undefined | null => {
    const trimmed = roomPasswordInput.trim();
    if (!trimmed) return undefined;
    if (trimmed.length < MIN_ROOM_PASSWORD_LENGTH || trimmed.length > MAX_ROOM_PASSWORD_LENGTH) {
      const message = `Senha da sala deve ter de ${MIN_ROOM_PASSWORD_LENGTH} a ${MAX_ROOM_PASSWORD_LENGTH} caracteres.`;
      logRenderer('warn', 'ui', message);
      setError(message);
      return null;
    }
    return trimmed;
  };

  const createRoomMessage = (password: string | undefined, displayName: string) => ({
    type: 'create-room' as const,
    ...(displayName ? { displayName } : {}),
    ...(password ? { password } : {}),
    protocolVersion: PROTOCOL_VERSION,
  });

  const joinRoomMessage = (password: string | undefined, displayName: string, code: string) => ({
    type: 'join-room' as const,
    roomCode: code,
    ...(displayName ? { displayName } : {}),
    ...(password ? { password } : {}),
    protocolVersion: PROTOCOL_VERSION,
  });

  const handleConfirmSource = async (selection: CaptureSelection) => {
    if (isConnecting) return;
    setPickerOpen(false);
    setError(null);
    session.setActiveQuality(selection.quality);

    if (inRoom && pickerIntentRef.current === 'in-room-stream') {
      if (!session.signalingRef.current?.isConnected()) {
        setError('Aguardando reconexão com o servidor de sinalização.');
        return;
      }
      try {
        const stream = await session.startCaptureWithSelection(selection);
        session.peerManagerRef.current?.setLocalStream(stream, selection.quality);
        if (!session.isLocalStreamingRef.current) {
          try {
            session.signalingRef.current?.send({ type: 'stream-state', isStreaming: true });
          } catch {
            // Signaling dropped between capture and send; reconnect rejoin restores state.
          }
        }
      } catch (err) {
        await session.stopLocalMedia();
        if (session.isLocalStreamingRef.current) {
          session.peerManagerRef.current?.clearLocalStream();
          try {
            session.signalingRef.current?.send({ type: 'stream-state', isStreaming: false });
          } catch {
            // Ignore signaling errors if already disconnected
          }
        }
        const message = err instanceof Error ? err.message : 'Erro ao iniciar transmissão.';
        logRenderer('error', 'capture', message);
        setError(message);
      }
      return;
    }

    const password = validatedRoomPassword();
    if (password === null) return;
    setIsConnecting(true);
    try {
      const stream = await session.startCaptureWithSelection(selection);
      const sanitizedName = sanitizeDisplayName(displayNameInput);
      await session.connectAndSetupRoom({
        signalingUrl,
        displayName: displayNameInput,
        password,
        initialStream: stream,
        onConnected: (client) => client.send(createRoomMessage(password, sanitizedName)),
      });
    } catch (err) {
      await session.cleanupSession();
      const message = err instanceof Error ? err.message : 'Erro ao criar sala.';
      logRenderer('error', 'ui', message);
      setError(message);
    } finally {
      setIsConnecting(false);
    }
  };

  const handleCreateEmptyRoom = async () => {
    if (isConnecting) return;
    setError(null);
    const password = validatedRoomPassword();
    if (password === null) return;
    setIsConnecting(true);
    try {
      const sanitizedName = sanitizeDisplayName(displayNameInput);
      await session.connectAndSetupRoom({
        signalingUrl,
        displayName: displayNameInput,
        password,
        initialStream: null,
        onConnected: (client) => client.send(createRoomMessage(password, sanitizedName)),
      });
    } catch (err) {
      await session.cleanupSession();
      const message = err instanceof Error ? err.message : 'Erro ao criar sala.';
      logRenderer('error', 'ui', message);
      setError(message);
    } finally {
      setIsConnecting(false);
    }
  };

  const handleJoinRoom = async () => {
    if (isConnecting) return;
    setError(null);
    const code = normalizeRoomCode(roomCodeInput);
    if (!isValidRoomCode(code)) {
      setError(
        `Código de sala inválido. Use de ${MIN_ROOM_CODE_LENGTH} a ${MAX_ROOM_CODE_LENGTH} letras, números ou hífen (ex.: SALINHA).`,
      );
      return;
    }
    const password = validatedRoomPassword();
    if (password === null) return;

    setIsConnecting(true);
    try {
      const sanitizedName = sanitizeDisplayName(displayNameInput);
      recordRoomCode(code);
      await session.connectAndSetupRoom({
        signalingUrl,
        displayName: displayNameInput,
        password,
        initialStream: null,
        onConnected: (client) => client.send(joinRoomMessage(password, sanitizedName, code)),
      });
    } catch (err) {
      await session.cleanupSession();
      const message = err instanceof Error ? err.message : 'Erro ao entrar na sala.';
      logRenderer('error', 'ui', message);
      setError(message);
    } finally {
      setIsConnecting(false);
    }
  };

  const handleCopyCode = async () => {
    if (!activeRoomCode) return;
    if (await copyTextToClipboard(activeRoomCode)) {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } else {
      logRenderer('error', 'ui', 'Falha ao copiar código da sala.');
      setError('Não foi possível copiar o código da sala.');
    }
  };

  const parsedSignalingUrl = parseSignalingUrl(signalingUrl);

  const handleCopyDiagnostics = async () => {
    const text = buildDiagnosticsText({
      appVersion,
      platform: typeof navigator !== 'undefined' ? navigator.platform : 'desconhecida',
      connectionState,
      inRoom,
      peerCount: peers.length + (inRoom ? 1 : 0),
      streamingCount: peers.filter((p) => p.isStreaming).length + (isLocalStreaming ? 1 : 0),
      audioLabel: activeAudioLabel,
      signalingHost: parsedSignalingUrl?.hostname ?? null,
    });
    if (await copyTextToClipboard(text)) {
      setCopiedDiagnostics(true);
      setTimeout(() => setCopiedDiagnostics(false), 2000);
    } else {
      setError('Não foi possível copiar o diagnóstico.');
    }
  };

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
    visibleTiles.length <= 1 ? 'count-1' : visibleTiles.length <= 4 ? 'count-2' : 'count-3';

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
              onClick={() => void checkForUpdates()}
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
        onInstall={installUpdate}
        onRetry={() => void checkForUpdates()}
        onOpenReleases={() => {
          void window.electronAPI.openReleasesPage();
        }}
        onDismiss={dismissUpdate}
      />

      {error && (
        <div style={{ padding: '12px 20px 0' }}>
          <div className="error-banner" role="alert">
            {error}
          </div>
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
                {signalingUrl.trim() && !parsedSignalingUrl && (
                  <span className="field-hint warning">
                    URL inválida — use um endereço ws:// ou wss:// válido.
                  </span>
                )}
                {parsedSignalingUrl && !parsedSignalingUrl.isSecure && (
                  <span className="field-hint warning">
                    Conexão remota sem criptografia (ws://): nomes e sinalização trafegam em claro.
                    Prefira um servidor wss://.
                  </span>
                )}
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
                <div className="field-group">
                  <label className="field-label" htmlFor="room-password-create">
                    Senha da sala (opcional)
                  </label>
                  <input
                    id="room-password-create"
                    className="input"
                    type="password"
                    autoComplete="new-password"
                    value={roomPasswordInput}
                    onChange={(e) => setRoomPasswordInput(e.target.value)}
                    placeholder={`Mín. ${MIN_ROOM_PASSWORD_LENGTH} caracteres`}
                    maxLength={MAX_ROOM_PASSWORD_LENGTH}
                  />
                </div>
                <button
                  className="btn btn-primary"
                  disabled={isConnecting}
                  onClick={() => {
                    setError(null);
                    pickerIntentRef.current = 'create-and-stream';
                    setPickerOpen(true);
                  }}
                >
                  Criar e Transmitir
                </button>
                <button
                  className="btn btn-secondary"
                  disabled={isConnecting}
                  onClick={() => void handleCreateEmptyRoom()}
                >
                  Criar Sala Vazia
                </button>
              </div>

              <div className="action-box">
                <h2>Entrar na Sala</h2>
                <p>
                  Use um código fixo (ex.: SALINHA) — se a sala ainda não existir, ela é criada
                  automaticamente.
                </p>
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
                <div className="field-group">
                  <label className="field-label" htmlFor="room-password-join">
                    Senha da sala (se houver)
                  </label>
                  <input
                    id="room-password-join"
                    className="input"
                    type="password"
                    autoComplete="current-password"
                    value={roomPasswordInput}
                    onChange={(e) => setRoomPasswordInput(e.target.value)}
                    placeholder="Senha definida na criação"
                    maxLength={MAX_ROOM_PASSWORD_LENGTH}
                  />
                </div>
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
                <button
                  className="btn btn-secondary"
                  disabled={isConnecting}
                  onClick={() => void handleJoinRoom()}
                >
                  Entrar na Sala
                </button>
              </div>
            </div>

            <div>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void handleCopyDiagnostics()}
              >
                {copiedDiagnostics ? 'Diagnóstico copiado!' : 'Copiar diagnóstico'}
              </button>
              <span className="field-hint">
                {' '}
                Inclui versão, estado da conexão e logs recentes (sem senha) para reportar
                problemas.
              </span>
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
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void handleCopyDiagnostics()}
              >
                {copiedDiagnostics ? 'Diagnóstico copiado!' : 'Diagnóstico'}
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
                  disabled={!isSignalingConnected || isConnecting}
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
                    disabled={!isSignalingConnected || isConnecting}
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
                  <button
                    className="btn btn-secondary"
                    onClick={() => void session.handleStopLocalStream()}
                  >
                    Parar Transmissão
                  </button>
                </>
              )}
              <button className="btn btn-danger" onClick={() => void session.handleLeaveRoom()}>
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
                        localHidden
                          ? session.handleShowStream('local')
                          : session.handleHideStream('local')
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
                        peerHidden
                          ? session.handleShowStream(peer.peerId)
                          : session.handleHideStream(peer.peerId)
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
                onClick={session.handleShowAllStreams}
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
                  onClick={session.handleShowAllStreams}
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
                    onVolumeChange={tile.isLocal ? undefined : session.handleTileVolumeChange}
                    onToggleMute={tile.isLocal ? undefined : session.handleTileToggleMute}
                    onToggleFocus={session.handleTileToggleFocus}
                    onHide={session.handleHideStream}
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
