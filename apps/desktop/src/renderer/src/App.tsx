import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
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
import {
  ActivityIcon,
  BrandMarkIcon,
  CheckIcon,
  CopyIcon,
  EyeIcon,
  LogInIcon,
  LogOutIcon,
  MonitorUpIcon,
  PlusIcon,
  RefreshCwIcon,
  SquareIcon,
} from './components/icons';
import { ParticipantChip } from './components/ParticipantChip';
import { SourcePickerModal } from './components/SourcePickerModal';
import { findMatchingAppIndex } from './components/sourceMatching';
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
import { loadCapturePreferences, saveLastCapture, type LastCapture } from './storage/preferences';
import { computeOutboundVideoEncoding, type InboundVideoStats } from './webrtc/peerManager';
import { isStreamHidden, partitionStreamsByVisibility } from './webrtc/streamVisibility';
import { parseSignalingUrl } from './webrtc/signalingUrl';

type PickerIntent = 'create-and-stream' | 'in-room-stream';
type PendingAction = 'create-stream' | 'create-empty' | 'join' | 'join-stream';

function getGridCountClass(count: number): string {
  if (count <= 1) return 'count-1';
  if (count === 2) return 'count-2';
  if (count === 3) return 'count-3t';
  if (count === 4) return 'count-4';
  if (count === 7) return 'count-7';
  return 'count-3';
}

function translateRtcState(
  state: string | undefined,
): { text: string; kind?: 'warning' | 'error' } | undefined {
  switch (state) {
    case undefined:
    case 'connected':
    case 'completed':
      return undefined;
    case 'new':
    case 'connecting':
      return { text: 'Conectando…', kind: 'warning' };
    case 'disconnected':
      return { text: 'Reconectando…', kind: 'warning' };
    case 'failed':
    case 'closed':
      return { text: 'Falha na conexão', kind: 'error' };
    default:
      return { text: state };
  }
}

function formatStatsBadge(stats: InboundVideoStats): string | undefined {
  if (stats.kbps <= 0 && stats.fps <= 0) return undefined;
  const bitrate =
    stats.kbps >= 1000
      ? `${(stats.kbps / 1000).toFixed(1).replace('.', ',')} Mb/s`
      : `${stats.kbps} kb/s`;
  const res =
    stats.height >= 1000
      ? '1080p'
      : stats.height >= 700
        ? '720p'
        : stats.height > 0
          ? `${stats.height}p`
          : '';
  return [bitrate, stats.fps > 0 ? `${stats.fps} fps` : '', res].filter(Boolean).join(' · ');
}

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
    outboundConnectionStates,
    remotePausedBy,
    inboundStats,
    reconnectInfo,
    activeQuality,
    getEffectiveOutboundEncoding,
    handleHideStream,
    handleShowStream,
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
  const [pendingAction, setPendingAction] = useState<PendingAction | null>(null);
  const isConnecting = pendingAction !== null;
  const [lastCaptureSummary, setLastCaptureSummary] = useState<LastCapture | null>(
    () => loadCapturePreferences(window.localStorage).lastCapture ?? null,
  );
  const copiedTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const diagnosticsTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (copiedTimerRef.current) clearTimeout(copiedTimerRef.current);
      if (diagnosticsTimerRef.current) clearTimeout(diagnosticsTimerRef.current);
    };
  }, []);

  const pickerIntentRef = useRef<PickerIntent>('create-and-stream');

  const recordRoomCode = useCallback((code: string) => {
    setRoomHistory((prev) => {
      const next = addToHistory(prev, code, MAX_ROOM_HISTORY);
      saveHistory(window.localStorage, ROOM_CODES_KEY, next);
      return next;
    });
  }, []);

  const parsedSignalingUrl = parseSignalingUrl(signalingUrl);
  const canConnect = parsedSignalingUrl !== null;

  const openCreateAndStream = () => {
    if (isConnecting) return;
    // Validate before opening the picker so an invalid password/URL never
    // wastes a full source selection first.
    if (!canConnect) {
      setError('Informe um servidor de sinalização válido (ws:// ou wss://).');
      return;
    }
    if (validatedRoomPassword() === null) return;
    setError(null);
    pickerIntentRef.current = 'create-and-stream';
    setPickerOpen(true);
  };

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
    const rememberLastCapture = () => {
      const lastCapture: LastCapture = {
        sourceId: selection.videoSource.id,
        kind: selection.videoSource.kind,
        name:
          selection.videoSource.name ||
          (selection.videoSource.kind === 'screen' ? 'Tela' : 'Janela'),
        audioMode: selection.audioMode,
        quality: selection.quality,
        appIndex: selection.appIndex,
        appName: selection.appName,
        binary: selection.binary ?? null,
        pid: selection.pid ?? null,
      };
      saveLastCapture(window.localStorage, lastCapture);
      setLastCaptureSummary(lastCapture);
    };

    if (inRoom && pickerIntentRef.current === 'in-room-stream') {
      if (!session.signalingRef.current?.isConnected()) {
        setError('Aguardando reconexão com o servidor de sinalização.');
        return;
      }
      setPendingAction('create-stream');
      try {
        const stream = await session.startCaptureWithSelection(selection);
        rememberLastCapture();
        session.peerManagerRef.current?.setLocalStream(stream, selection.quality);
        if (!session.isLocalStreamingRef.current) {
          session.setIsLocalStreaming(true);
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
          session.setIsLocalStreaming(false);
          try {
            session.signalingRef.current?.send({ type: 'stream-state', isStreaming: false });
          } catch {
            // Ignore signaling errors if already disconnected
          }
        }
        const message = err instanceof Error ? err.message : 'Erro ao iniciar transmissão.';
        logRenderer('error', 'capture', message);
        setError(message);
      } finally {
        setPendingAction(null);
      }
      return;
    }

    const password = validatedRoomPassword();
    if (password === null) return;
    setPendingAction('create-stream');
    try {
      const stream = await session.startCaptureWithSelection(selection);
      rememberLastCapture();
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
      setPendingAction(null);
    }
  };

  const handleCreateEmptyRoom = async () => {
    if (isConnecting) return;
    setError(null);
    const password = validatedRoomPassword();
    if (password === null) return;
    setPendingAction('create-empty');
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
      setPendingAction(null);
    }
  };

  const handleJoinRoom = async (opts?: { autoStream?: boolean }) => {
    if (isConnecting) return;
    setError(null);
    const code = normalizeRoomCode(roomCodeInput);
    if (!isValidRoomCode(code)) {
      setError(
        `Código de sala inválido. Use de ${MIN_ROOM_CODE_LENGTH} a ${MAX_ROOM_CODE_LENGTH} letras, números, hífen ou underline (ex.: SALINHA).`,
      );
      return;
    }
    const password = validatedRoomPassword();
    if (password === null) return;

    setPendingAction(opts?.autoStream ? 'join-stream' : 'join');
    try {
      const sanitizedName = sanitizeDisplayName(displayNameInput);
      recordRoomCode(code);
      await session.connectAndSetupRoom({
        signalingUrl,
        displayName: displayNameInput,
        password,
        initialStream: null,
        onConnected: (client) => client.send(joinRoomMessage(password, sanitizedName, code)),
        autoStream: opts?.autoStream ?? false,
        onJoined: () => {
          pickerIntentRef.current = 'in-room-stream';
          setPickerOpen(true);
        },
      });
    } catch (err) {
      await session.cleanupSession();
      const message = err instanceof Error ? err.message : 'Erro ao entrar na sala.';
      logRenderer('error', 'ui', message);
      setError(message);
    } finally {
      setPendingAction(null);
    }
  };

  const handleCopyCode = async () => {
    if (!activeRoomCode) return;
    if (await copyTextToClipboard(activeRoomCode)) {
      setCopied(true);
      if (copiedTimerRef.current) clearTimeout(copiedTimerRef.current);
      copiedTimerRef.current = setTimeout(() => setCopied(false), 3000);
    } else {
      logRenderer('error', 'ui', 'Falha ao copiar código da sala.');
      setError('Não foi possível copiar o código da sala.');
    }
  };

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
      if (diagnosticsTimerRef.current) clearTimeout(diagnosticsTimerRef.current);
      diagnosticsTimerRef.current = setTimeout(() => setCopiedDiagnostics(false), 3000);
    } else {
      setError('Não foi possível copiar o diagnóstico.');
    }
  };

  const handleToggleParticipant = useCallback(
    (id: string) => {
      if (isStreamHidden(hiddenStreamIds, id)) {
        handleShowStream(id);
      } else {
        handleHideStream(id);
      }
    },
    [hiddenStreamIds, handleHideStream, handleShowStream],
  );

  const handleOpenReleases = useCallback(() => {
    void window.electronAPI.openReleasesPage().catch(() => {});
  }, []);

  const [retransmitting, setRetransmitting] = useState(false);

  const handleRetransmitLast = async () => {
    const last = lastCaptureSummary;
    if (!last || isConnecting || retransmitting) return;
    setRetransmitting(true);
    try {
      const [videos, audio] = await Promise.all([
        window.electronAPI.listVideoSources(),
        window.electronAPI.listAudioSources(),
      ]);
      const exact = videos.find((v) => v.id === last.sourceId);
      const uniqueScreen =
        !exact && last.kind === 'screen'
          ? videos.filter((v) => v.kind === 'screen' && v.name === last.name).length === 1
            ? videos.find((v) => v.kind === 'screen' && v.name === last.name)
            : undefined
          : undefined;
      const source = exact ?? uniqueScreen;
      if (!source) {
        pickerIntentRef.current = 'in-room-stream';
        setError(null);
        setPickerOpen(true);
        return;
      }

      let audioMode = last.audioMode;
      let appIndex = last.appIndex;
      let appName = last.appName;
      let binary: string | null | undefined = last.binary;
      let pid: string | null | undefined = last.pid;
      if (audioMode === 'app') {
        const matchedApp =
          audio.apps.find((a) => last.pid && a.pid === last.pid) ??
          audio.apps.find(
            (a) => last.binary && a.binary === last.binary && a.appName === last.appName,
          ) ??
          (() => {
            const idx = findMatchingAppIndex(source.name, audio);
            return idx !== undefined ? audio.apps.find((a) => a.index === idx) : undefined;
          })();
        if (matchedApp) {
          appIndex = matchedApp.index;
          appName = matchedApp.appName;
          binary = matchedApp.binary;
          pid = matchedApp.pid;
        } else {
          audioMode = audio.supportsSystemAudio ? 'system' : 'none';
          appIndex = undefined;
          appName = undefined;
          binary = null;
          pid = null;
        }
      }

      pickerIntentRef.current = 'in-room-stream';
      await handleConfirmSource({
        videoSource: source,
        audioMode,
        captureMethod: audio.captureMethod,
        appIndex,
        appName,
        binary,
        pid,
        quality: last.quality,
      });
    } catch {
      pickerIntentRef.current = 'in-room-stream';
      setPickerOpen(true);
    } finally {
      setRetransmitting(false);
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
        label:
          localDisplayName && localDisplayName !== 'Você' ? `${localDisplayName} (Você)` : 'Você',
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
  const gridCountClass = getGridCountClass(visibleTiles.length);
  const joinCodeValid = isValidRoomCode(normalizeRoomCode(roomCodeInput));
  const liveTilesCount = activeTiles.filter((t) => t.stream).length;
  const connectingTilesCount = activeTiles.length - liveTilesCount;
  const roomParticipantNames = [
    localDisplayName || 'Você',
    ...peers.map((peer) => peer.displayName),
  ];
  const roomParticipantsTooltip = `Participantes:\n${roomParticipantNames.join('\n')}`;
  const localHidden = isLocalStreaming && isStreamHidden(hiddenStreamIds, 'local');

  const pillText =
    inRoom && isSignalingConnected && isLocalStreaming ? 'Transmitindo (P2P)' : connectionState;
  const pillKindClass =
    inRoom && isSignalingConnected
      ? ' connected'
      : pillText.includes('incompatível') || pillText === 'Sinalização desconectada'
        ? ' is-error'
        : pillText.startsWith('Reconectando')
          ? ' is-warning'
          : '';

  const outboundValues = Object.values(outboundConnectionStates);
  const outboundFailed = outboundValues.filter((v) => v === 'failed').length;
  const outboundUnstable = outboundValues.filter(
    (v) => v === 'connecting' || v === 'disconnected' || v === 'new',
  ).length;
  const localStatusText = !isLocalStreaming
    ? undefined
    : outboundFailed > 0
      ? outboundFailed === 1
        ? 'Falha em 1 envio'
        : `Falha em ${outboundFailed} envios`
      : outboundUnstable > 0
        ? outboundUnstable === 1
          ? '1 envio instável'
          : `${outboundUnstable} envios instáveis`
        : undefined;
  const localStatusKind =
    outboundFailed > 0 ? 'error' : outboundUnstable > 0 ? 'warning' : undefined;

  const effectiveEncoding = isLocalStreaming ? getEffectiveOutboundEncoding() : undefined;
  const baseEncoding = computeOutboundVideoEncoding(activeQuality, 1);
  const qualityBadge =
    effectiveEncoding &&
    (effectiveEncoding.maxBitrate < baseEncoding.maxBitrate ||
      effectiveEncoding.scaleResolutionDownBy > baseEncoding.scaleResolutionDownBy)
      ? `${activeQuality} → máx. ${(effectiveEncoding.maxBitrate / 1_000_000).toFixed(1).replace('.', ',')} Mb/s${
          effectiveEncoding.scaleResolutionDownBy > 1 && activeQuality.startsWith('1080')
            ? ' ≈720p'
            : ''
        }`
      : undefined;
  const qualityBadgeTitle = qualityBadge
    ? `Qualidade escolhida ${activeQuality} limitada automaticamente com ${peers.length} participante(s) para manter a chamada estável`
    : undefined;

  const errorBanner = error ? (
    <div className="error-banner" role="alert">
      <span>{error}</span>
      <button
        type="button"
        className="btn btn-secondary btn-sm"
        aria-label="Fechar erro"
        onClick={() => setError(null)}
      >
        Fechar
      </button>
    </div>
  ) : null;

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <BrandMarkIcon size={24} />
          <span>Salinha P2P</span>
          {appVersion && <span className="version-badge">v{appVersion}</span>}
        </div>
        <div className="topbar-right">
          {updateStatus.state !== 'downloaded' && (
            <button
              type="button"
              className={`btn btn-secondary btn-sm${updateStatus.state === 'available' ? ' update-notice' : ''}`}
              disabled={
                updateStatus.state === 'checking' ||
                updateStatus.state === 'available' ||
                updateStatus.state === 'downloading'
              }
              onClick={() => void checkForUpdates()}
            >
              <RefreshCwIcon
                size={14}
                className={
                  updateStatus.state === 'checking' || updateStatus.state === 'downloading'
                    ? 'spin'
                    : undefined
                }
              />
              {updateStatus.state === 'checking'
                ? 'Verificando...'
                : updateStatus.state === 'available'
                  ? 'Nova versão disponível'
                  : updateStatus.state === 'downloading'
                    ? 'Baixando atualização...'
                    : 'Verificar atualização'}
            </button>
          )}
          <div
            className={`status-pill${pillKindClass}`}
            role="status"
            aria-live="polite"
            title={pillText}
          >
            {pillText}
          </div>
        </div>
      </header>

      <UpdateBanner
        status={updateStatus}
        currentVersion={appVersion}
        installing={installingUpdate}
        onInstall={installUpdate}
        onRetry={() => void checkForUpdates()}
        onOpenReleases={handleOpenReleases}
        onDismiss={dismissUpdate}
      />

      {inRoom && error && <div style={{ padding: '12px 20px 0' }}>{errorBanner}</div>}

      {inRoom && reconnectInfo && (
        <div className="reconnect-banner" role="status">
          Sem sinalização — reconectando (tentativa {reconnectInfo.attempt}, próxima em ~
          {Math.ceil(reconnectInfo.delayMs / 1000)}s). Transmissões já conectadas continuam; você
          volta à sala automaticamente.
        </div>
      )}

      {!inRoom ? (
        <main className="lobby-container">
          <div className="lobby-card">
            <div className="lobby-heading">
              <h1>Salinha P2P — Multi-Transmissão</h1>
              <p className="lobby-subtitle">
                Qualquer participante na sala pode transmitir sua tela com áudio isolado e assistir
                aos demais com controle de volume individual.
              </p>
            </div>

            {errorBanner}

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
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      document.getElementById('signaling-url')?.focus();
                    }
                  }}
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
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      document.getElementById('room-code')?.focus();
                    }
                  }}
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

            <div className="field-group">
              <label className="field-label" htmlFor="room-password">
                Senha da sala (opcional)
              </label>
              <input
                id="room-password"
                className="input"
                type="password"
                autoComplete="off"
                value={roomPasswordInput}
                onChange={(e) => setRoomPasswordInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    if (roomCodeInput.trim()) {
                      void handleJoinRoom();
                    } else {
                      openCreateAndStream();
                    }
                  }
                }}
                placeholder={`Mín. ${MIN_ROOM_PASSWORD_LENGTH} caracteres`}
                maxLength={MAX_ROOM_PASSWORD_LENGTH}
              />
              <span className="field-hint">
                Na criação, protege a sala; ao entrar, use a senha de quem criou.
              </span>
            </div>

            <div className="actions-grid">
              <div className="action-box">
                <h2>Criar Sala</h2>
                <p>Crie uma sala nova e comece transmitindo agora ou entre apenas para assistir.</p>
                <button
                  className="btn btn-primary"
                  disabled={isConnecting || !canConnect}
                  aria-busy={pendingAction === 'create-stream'}
                  title={!canConnect ? 'Informe um servidor válido (ws:// ou wss://)' : undefined}
                  onClick={openCreateAndStream}
                >
                  <MonitorUpIcon />
                  {pendingAction === 'create-stream' ? 'Conectando…' : 'Criar e Transmitir'}
                </button>
                <button
                  className="btn btn-secondary"
                  disabled={isConnecting || !canConnect}
                  aria-busy={pendingAction === 'create-empty'}
                  title={!canConnect ? 'Informe um servidor válido (ws:// ou wss://)' : undefined}
                  onClick={() => void handleCreateEmptyRoom()}
                >
                  <PlusIcon />
                  {pendingAction === 'create-empty' ? 'Criando sala…' : 'Criar Sala Vazia'}
                </button>
              </div>

              <div className="action-box">
                <h2>Entrar na Sala</h2>
                <p>
                  Use um código fixo (ex.: SALINHA) — se a sala ainda não existir, ela é criada
                  automaticamente.
                </p>
                <div className="field-group">
                  <label className="field-label" htmlFor="room-code">
                    Código da sala
                  </label>
                  <input
                    id="room-code"
                    className="input mono"
                    value={roomCodeInput}
                    onChange={(e) => setRoomCodeInput(e.target.value.toUpperCase())}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        void handleJoinRoom();
                      }
                    }}
                    aria-describedby="room-code-hint"
                    placeholder="Ex: SALINHA"
                    maxLength={MAX_ROOM_CODE_LENGTH}
                  />
                  <span className="field-hint" id="room-code-hint">
                    De {MIN_ROOM_CODE_LENGTH} a {MAX_ROOM_CODE_LENGTH} letras, números, hífen ou
                    underline (ex.: SALINHA).
                  </span>
                </div>
                {roomHistory.length > 0 && (
                  <div className="history-row">
                    {roomHistory.map((code) => (
                      <button
                        key={code}
                        type="button"
                        className="history-chip mono"
                        title="Preencher código"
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
                  disabled={isConnecting || !canConnect || !joinCodeValid}
                  aria-busy={pendingAction === 'join'}
                  title={
                    !canConnect
                      ? 'Informe um servidor válido (ws:// ou wss://)'
                      : !joinCodeValid
                        ? 'Informe um código de sala válido'
                        : undefined
                  }
                  onClick={() => void handleJoinRoom()}
                >
                  <LogInIcon />
                  {pendingAction === 'join' ? 'Entrando…' : 'Entrar na Sala'}
                </button>
                <button
                  className="btn btn-secondary"
                  disabled={isConnecting || !canConnect || !joinCodeValid}
                  aria-busy={pendingAction === 'join-stream'}
                  title={
                    !canConnect
                      ? 'Informe um servidor válido (ws:// ou wss://)'
                      : !joinCodeValid
                        ? 'Informe um código de sala válido'
                        : undefined
                  }
                  onClick={() => void handleJoinRoom({ autoStream: true })}
                >
                  <MonitorUpIcon />
                  {pendingAction === 'join-stream' ? 'Entrando…' : 'Entrar e Transmitir'}
                </button>
              </div>
            </div>

            <div>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                aria-live="polite"
                onClick={() => void handleCopyDiagnostics()}
              >
                {copiedDiagnostics ? <CheckIcon size={14} /> : <ActivityIcon size={14} />}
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
              <button
                className="btn btn-secondary"
                aria-live="polite"
                onClick={() => void handleCopyCode()}
              >
                {copied ? <CheckIcon /> : <CopyIcon />}
                {copied ? 'Copiado!' : 'Copiar Código'}
              </button>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                aria-live="polite"
                onClick={() => void handleCopyDiagnostics()}
              >
                {copiedDiagnostics ? <CheckIcon size={14} /> : <ActivityIcon size={14} />}
                {copiedDiagnostics ? 'Diagnóstico copiado!' : 'Diagnóstico'}
              </button>
              <span
                className="status-pill"
                title={roomParticipantsTooltip}
                aria-label={`${peers.length + 1} na sala: ${roomParticipantNames.join(', ')}`}
              >
                {peers.length + 1} na sala
              </span>
              <span className="status-pill">{liveTilesCount} ao vivo</span>
              {connectingTilesCount > 0 && (
                <span className="status-pill is-warning">{connectingTilesCount} conectando</span>
              )}
              {hiddenTiles.length > 0 && (
                <span className="status-pill">
                  {visibleTiles.length} visíveis · {hiddenTiles.length}{' '}
                  {hiddenTiles.length === 1 ? 'oculta' : 'ocultas'}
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
                <>
                  {lastCaptureSummary && (
                    <button
                      className="btn btn-primary"
                      disabled={!isSignalingConnected || isConnecting || retransmitting}
                      aria-busy={retransmitting}
                      title={`Transmitir de novo: ${lastCaptureSummary.name}`}
                      onClick={() => void handleRetransmitLast()}
                    >
                      <MonitorUpIcon />
                      {retransmitting
                        ? 'Preparando transmissão…'
                        : `Transmitir de novo: ${lastCaptureSummary.name}`}
                    </button>
                  )}
                  <button
                    className={lastCaptureSummary ? 'btn btn-secondary' : 'btn btn-primary'}
                    disabled={!isSignalingConnected || isConnecting}
                    title={
                      !isSignalingConnected
                        ? 'Aguardando reconexão com o servidor de sinalização'
                        : undefined
                    }
                    onClick={() => {
                      pickerIntentRef.current = 'in-room-stream';
                      setPickerOpen(true);
                    }}
                  >
                    <MonitorUpIcon />
                    {lastCaptureSummary ? 'Escolher outra tela' : 'Transmitir Tela'}
                  </button>
                </>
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
                      pickerIntentRef.current = 'in-room-stream';
                      setPickerOpen(true);
                    }}
                  >
                    <RefreshCwIcon />
                    Trocar Tela / Áudio
                  </button>
                  <button
                    className="btn btn-secondary"
                    onClick={() => void session.handleStopLocalStream()}
                  >
                    <SquareIcon />
                    Parar Transmissão
                  </button>
                </>
              )}
              <button
                className="btn btn-danger-ghost"
                onClick={() => void session.handleLeaveRoom()}
              >
                <LogOutIcon />
                Sair da Sala
              </button>
            </div>
          </div>

          <div className="participants-bar">
            <span className="field-label">Participantes:</span>
            <ParticipantChip
              id="local"
              name={localDisplayName || 'Você'}
              isLocal
              hasStream={isLocalStreaming}
              streaming={isLocalStreaming}
              hidden={localHidden}
              onToggle={handleToggleParticipant}
            />
            {peers.map((peer) => {
              const peerHasStream = peer.isStreaming || Boolean(remoteStreams[peer.peerId]);
              return (
                <ParticipantChip
                  key={peer.peerId}
                  id={peer.peerId}
                  name={peer.displayName}
                  hasStream={peerHasStream}
                  streaming={peerHasStream}
                  rtcState={remoteConnectionStates[peer.peerId]}
                  hidden={peerHasStream && isStreamHidden(hiddenStreamIds, peer.peerId)}
                  pausedByMe={isLocalStreaming && Boolean(remotePausedBy[peer.peerId])}
                  onToggle={handleToggleParticipant}
                />
              );
            })}
            {hiddenTiles.length > 0 && (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                aria-label="Mostrar todas as transmissões ocultas"
                onClick={session.handleShowAllStreams}
              >
                Mostrar todas ({hiddenTiles.length}{' '}
                {hiddenTiles.length === 1 ? 'oculta' : 'ocultas'})
              </button>
            )}
          </div>

          {activeTiles.length === 0 ? (
            <div className="empty-stage">
              <p>Ninguém está transmitindo no momento.</p>
              <button
                className="btn btn-primary"
                disabled={!isSignalingConnected || isConnecting}
                title={
                  !isSignalingConnected
                    ? 'Aguardando reconexão com o servidor de sinalização'
                    : undefined
                }
                onClick={() => {
                  pickerIntentRef.current = 'in-room-stream';
                  setPickerOpen(true);
                }}
              >
                <MonitorUpIcon />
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
              {hiddenTiles.map((tile) => (
                <span key={tile.id} className="status-pill" title={tile.label}>
                  {tile.label}
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    aria-label={`Mostrar tela de ${tile.label}`}
                    onClick={() => session.handleShowStream(tile.id)}
                  >
                    <EyeIcon size={14} />
                    Ver tela
                  </button>
                </span>
              ))}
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
                    disabled={!isSignalingConnected || isConnecting}
                    title={
                      !isSignalingConnected
                        ? 'Aguardando reconexão com o servidor de sinalização'
                        : undefined
                    }
                    onClick={() => {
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
                const translated = tile.isLocal
                  ? undefined
                  : translateRtcState(remoteConnectionStates[tile.id]);
                const stats = tile.isLocal ? undefined : inboundStats[tile.id];
                const statsBadge = stats ? formatStatsBadge(stats) : undefined;
                const statsKind =
                  stats && (stats.lossPct > 2 || stats.jitterMs > 30) ? 'warning' : undefined;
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
                    qualityBadge={tile.isLocal ? qualityBadge : undefined}
                    qualityBadgeTitle={tile.isLocal ? qualityBadgeTitle : undefined}
                    statsBadge={statsBadge}
                    statusText={tile.isLocal ? localStatusText : translated?.text}
                    statusKind={tile.isLocal ? localStatusKind : (statsKind ?? translated?.kind)}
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

      {pickerOpen && (
        <SourcePickerModal
          isOpen={pickerOpen}
          onClose={() => setPickerOpen(false)}
          onConfirm={(selection) => void handleConfirmSource(selection)}
        />
      )}
    </div>
  );
}
