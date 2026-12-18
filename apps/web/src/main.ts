import {
  iceServersHaveTurn,
  isValidRoomCode,
  normalizeRoomCode,
  sanitizeDisplayName,
  type PeerInfo,
} from '@p2p/shared';
import {
  fetchRemoteIceServers,
  fetchSignalingIceServers,
  isValidSignalingUrl,
  parseInvitePaste,
  resolveWebConfig,
  type InvitePaste,
  type RememberedJoin,
  type WebConfig,
} from './config.js';
import {
  ViewerClient,
  type IceServerLike,
  type PeerConnectionLike,
  type SocketLike,
  type ViewerStatus,
  type ViewerStatusDetail,
} from './viewerClient.js';
import './style.css';

const LAST_JOIN_KEY = 'salinha-web:last-join';
const LEFT_KEY_PREFIX = 'salinha-web:left:';

function storageGet(kind: 'local' | 'session', key: string): string | null {
  try {
    return (kind === 'local' ? localStorage : sessionStorage).getItem(key);
  } catch {
    return null;
  }
}

function storageSet(kind: 'local' | 'session', key: string, value: string): void {
  try {
    (kind === 'local' ? localStorage : sessionStorage).setItem(key, value);
  } catch {
    // Storage indisponível (privado/bloqueado): segue sem lembrar.
  }
}

function loadRemembered(): RememberedJoin | undefined {
  const raw = storageGet('local', LAST_JOIN_KEY);
  if (!raw) return undefined;
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    const remembered: RememberedJoin = {};
    if (typeof parsed.signalingUrl === 'string') remembered.signalingUrl = parsed.signalingUrl;
    if (typeof parsed.roomCode === 'string') remembered.roomCode = parsed.roomCode;
    if (typeof parsed.displayName === 'string') remembered.displayName = parsed.displayName;
    return remembered;
  } catch {
    return undefined;
  }
}

const config: WebConfig = resolveWebConfig(
  import.meta.env,
  window.location.search,
  loadRemembered(),
);
let turnCredentialsUrl: string | undefined = config.turnCredentialsUrl;

function mustGet<T extends HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) throw new Error(`Elemento ausente: ${id}`);
  return el as T;
}

const form = mustGet<HTMLFormElement>('join-form');
const signalingInput = mustGet<HTMLInputElement>('signaling-url');
const roomInput = mustGet<HTMLInputElement>('room-code');
const nameInput = mustGet<HTMLInputElement>('display-name');
const passwordInput = mustGet<HTMLInputElement>('room-password');
const passwordToggleBtn = mustGet<HTMLButtonElement>('password-toggle');
const joinBtn = mustGet<HTMLButtonElement>('join-btn');
const leaveBtn = mustGet<HTMLButtonElement>('leave-btn');
const copyLinkBtn = mustGet<HTMLButtonElement>('copy-link-btn');
const statusEl = mustGet<HTMLSpanElement>('status');
const errorBanner = mustGet<HTMLParagraphElement>('error-banner');
const peersList = mustGet<HTMLUListElement>('peers-list');
const stage = mustGet<HTMLElement>('stage');
const emptyState = mustGet<HTMLParagraphElement>('empty-state');
const srAnnouncer = mustGet<HTMLSpanElement>('sr-announcer');

interface Tile {
  root: HTMLElement;
  video: HTMLVideoElement;
  stream: MediaStream;
  badge: HTMLElement;
  title: HTMLElement;
  soundBtn: HTMLButtonElement;
  volumeInput: HTMLInputElement;
  volumeValue: HTMLOutputElement;
  lastVolume: number;
  pauseBtn: HTMLButtonElement;
  spotlightBtn: HTMLButtonElement;
  peerId: string;
  streamPeerId: string;
  pausedByButton: boolean;
  pausedByVisibility: boolean;
  userMuted: boolean;
  autoplayBlocked: boolean;
  playbackStarted: boolean;
  reconnecting: boolean;
}

const tiles = new Map<string, Tile>();
const pendingRemovals = new Map<string, ReturnType<typeof setTimeout>>();
let client: ViewerClient | null = null;
/** Cancela um join() assíncrono em andamento quando o usuário sai no meio. */
let joinGeneration = 0;
let peersById = new Map<string, PeerInfo>();
let currentStatus: ViewerStatus = 'left';
let lastErrorCode: string | null = null;
let tileCounter = 0;

/**
 * Nem todo navegador honra `HTMLMediaElement.volume` (iOS Safari ignora o
 * setter). Onde não honra, o slider é escondido e vale só o botão Som (muted).
 */
const VOLUME_SLIDER_SUPPORTED = (() => {
  const probe = document.createElement('video');
  probe.volume = 0.5;
  return probe.volume === 0.5;
})();

function showError(message: string | null): void {
  if (message === null) {
    errorBanner.hidden = true;
    errorBanner.textContent = '';
    return;
  }
  // Texto primeiro, visibilidade no frame seguinte: leitores de tela anunciam o alert.
  errorBanner.textContent = message;
  requestAnimationFrame(() => {
    errorBanner.hidden = false;
  });
}

function announce(text: string): void {
  srAnnouncer.textContent = '';
  requestAnimationFrame(() => {
    srAnnouncer.textContent = text;
  });
}

function peerTitle(peerId: string): string {
  return peersById.get(peerId)?.displayName ?? 'Participante';
}

function updateEmptyState(): void {
  const hasTiles = tiles.size > 0;
  emptyState.hidden = hasTiles;
  if (hasTiles) return;

  const peers = [...peersById.values()];
  let text: string;
  switch (currentStatus) {
    case 'connecting':
      text =
        'Conectando à sala… se o servidor for plano free, ele pode estar acordando (até ~1 min).';
      break;
    case 'connected': {
      const streaming = peers.find((peer) => peer.isStreaming);
      if (peers.length === 0) {
        text =
          'Você está na sala, mas ninguém mais entrou ainda. Aguarde quem transmite abrir a sala — se esperava alguém agora, confira o código e o servidor.';
      } else if (streaming) {
        text = `${streaming.displayName} está transmitindo — conectando ao vídeo…`;
      } else {
        text = `${peers.map((peer) => peer.displayName).join(', ')} está na sala — aguardando iniciar a transmissão.`;
      }
      break;
    }
    case 'disconnected':
      text = 'Conexão caiu — reconectando…';
      break;
    case 'error':
      text = 'Não foi possível entrar ou assistir. Veja o motivo acima e tente de novo.';
      break;
    case 'left':
    default:
      text = 'Nenhuma transmissão aberta. Entre na sala e aguarde quem transmite iniciar a tela.';
      break;
  }
  emptyState.textContent = text;
}

function renderPeers(peers: PeerInfo[]): void {
  const previous = peersById;
  peersById = new Map(peers.map((peer) => [peer.peerId, peer]));

  // Anuncia mudanças pra quem usa leitor de tela (a lista inicial é silenciosa).
  if (previous.size > 0 && currentStatus === 'connected') {
    for (const [peerId, prev] of previous) {
      const now = peersById.get(peerId);
      if (!now) announce(`${prev.displayName} saiu da sala`);
      else if (!prev.isStreaming && now.isStreaming)
        announce(`${now.displayName} começou a transmitir`);
      else if (prev.isStreaming && !now.isStreaming)
        announce(`${now.displayName} parou de transmitir`);
    }
    for (const [peerId, peer] of peersById) {
      if (!previous.has(peerId)) announce(`${peer.displayName} entrou na sala`);
    }
  }

  peersList.hidden = peers.length === 0;
  peersList.replaceChildren(
    ...peers.map((peer) => {
      const li = document.createElement('li');
      if (peer.isStreaming) li.className = 'is-streaming';
      li.textContent = `${peer.displayName} — ${peer.isStreaming ? 'transmitindo' : 'assistindo'}`;
      return li;
    }),
  );
  for (const tile of tiles.values()) {
    syncTileNames(tile);
  }
  updateEmptyState();
}

function statusMessage(status: ViewerStatus, detail?: ViewerStatusDetail): string | undefined {
  if (status === 'disconnected' && detail) {
    const secs = Math.max(1, Math.round((detail.nextRetryMs ?? 2_000) / 1000));
    const coldHint =
      detail.attempt <= 2
        ? ' · se o servidor for plano free, ele pode estar acordando (até ~1 min)'
        : '';
    return `Desconectado — nova tentativa ${detail.attempt} em ~${secs}s${coldHint}`;
  }
  if (status === 'connecting' && detail && detail.attempt > 1) {
    return `Conectando… (tentativa ${detail.attempt})`;
  }
  return undefined;
}

function setStatus(status: ViewerStatus, message?: string): void {
  currentStatus = status;
  const labels: Record<ViewerStatus, string> = {
    connecting: 'Conectando…',
    connected: 'Conectado à sala',
    disconnected: 'Desconectado — reconectando…',
    error: 'Erro ao entrar — veja a mensagem abaixo',
    left: 'Fora da sala',
  };
  statusEl.dataset.status = status;
  statusEl.textContent = message ?? labels[status];
  updateEmptyState();
}

function syncSound(tile: Tile): void {
  const muted = tile.video.muted;
  const btnText = muted ? 'Ativar som' : 'Som ligado';
  if (tile.soundBtn.textContent !== btnText) tile.soundBtn.textContent = btnText;
  const pressed = String(!muted);
  if (tile.soundBtn.getAttribute('aria-pressed') !== pressed) {
    tile.soundBtn.setAttribute('aria-pressed', pressed);
  }
  // Nome estável ("Som de X"); quem carrega o estado é o aria-pressed.
  const soundLabel = `Som de ${peerTitle(tile.peerId)}`;
  if (tile.soundBtn.getAttribute('aria-label') !== soundLabel) {
    tile.soundBtn.setAttribute('aria-label', soundLabel);
  }
  tile.soundBtn.classList.toggle('needs-attention', muted && tile.autoplayBlocked);
  const pct = Math.round((muted ? 0 : tile.video.volume) * 100);
  if (tile.volumeInput.value !== String(pct)) tile.volumeInput.value = String(pct);
  const valueText = muted ? '0%, silenciado' : `${pct}%`;
  if (tile.volumeInput.getAttribute('aria-valuetext') !== valueText) {
    tile.volumeInput.setAttribute('aria-valuetext', valueText);
  }
  const sliderLabel = `Volume de ${peerTitle(tile.peerId)}`;
  if (tile.volumeInput.getAttribute('aria-label') !== sliderLabel) {
    tile.volumeInput.setAttribute('aria-label', sliderLabel);
  }
  if (tile.volumeValue.textContent !== `${pct}%`) tile.volumeValue.textContent = `${pct}%`;
}

function syncPause(tile: Tile): void {
  const paused = tile.pausedByButton || tile.pausedByVisibility;
  tile.pauseBtn.textContent = paused ? 'Retomar' : 'Pausar';
  tile.pauseBtn.setAttribute('aria-pressed', String(paused));
  tile.pauseBtn.setAttribute(
    'aria-label',
    `${paused ? 'Retomar' : 'Pausar'} tela de ${peerTitle(tile.peerId)}`,
  );
  tile.root.classList.toggle('is-paused', tile.pausedByButton);
  updateBadge(tile);
}

function syncSpotlightButton(tile: Tile): void {
  const on = tile.root.classList.contains('spotlight');
  tile.spotlightBtn.setAttribute('aria-pressed', String(on));
  tile.spotlightBtn.setAttribute(
    'aria-label',
    `${on ? 'Reduzir' : 'Ampliar'} tela de ${peerTitle(tile.peerId)}`,
  );
}

function syncTileNames(tile: Tile): void {
  const name = peerTitle(tile.peerId);
  tile.title.textContent = name;
  tile.video.setAttribute('aria-label', `Tela de ${name}`);
  syncSound(tile);
  syncPause(tile);
  syncSpotlightButton(tile);
}

function updateBadge(tile: Tile): void {
  if (tile.reconnecting) {
    tile.badge.textContent = 'Reconectando…';
    tile.badge.hidden = false;
    return;
  }
  if (tile.pausedByButton || tile.pausedByVisibility) {
    tile.badge.textContent =
      tile.pausedByVisibility && !tile.pausedByButton ? 'Pausado — aba oculta' : 'Pausado';
    tile.badge.hidden = false;
    return;
  }
  if (tile.video.readyState < 2) {
    tile.badge.textContent = 'Carregando vídeo…';
    tile.badge.hidden = false;
    return;
  }
  tile.badge.hidden = true;
}

function muteOtherTiles(except: Tile): void {
  for (const tile of tiles.values()) {
    if (tile !== except && !tile.video.muted) {
      tile.video.muted = true;
      tile.userMuted = true;
      syncSound(tile);
    }
  }
}

function toggleSpotlight(tile: Tile): void {
  const on = tile.root.classList.toggle('spotlight');
  tile.root.title = on ? 'Clique para reduzir a tela' : 'Clique para ampliar a tela';
  syncSpotlightButton(tile);
}

function unmuteTile(tile: Tile): void {
  tile.video.volume = tile.lastVolume;
  tile.video.muted = false;
  tile.userMuted = false;
  tile.autoplayBlocked = false;
  muteOtherTiles(tile);
  syncSound(tile);
  void tile.video.play().catch(() => {
    tile.video.muted = true;
    tile.userMuted = true;
    syncSound(tile);
  });
}

function ensureTile(peerId: string, streamPeerId: string): Tile {
  const existing = tiles.get(streamPeerId);
  if (existing) return existing;

  tileCounter += 1;
  const titleId = `tile-title-${tileCounter}`;

  const root = document.createElement('section');
  root.className = 'tile';
  root.tabIndex = 0;
  root.setAttribute('aria-labelledby', titleId);
  root.title = 'Clique para ampliar a tela';

  const video = document.createElement('video');
  video.playsInline = true;
  video.autoplay = true;

  const badge = document.createElement('span');
  badge.className = 'tile-badge';
  badge.hidden = true;

  const bar = document.createElement('div');
  bar.className = 'tile-bar';

  const title = document.createElement('span');
  title.className = 'tile-title';
  title.id = titleId;
  title.textContent = peerTitle(peerId);

  const soundBtn = document.createElement('button');
  soundBtn.type = 'button';
  soundBtn.textContent = 'Som';

  const volumeInput = document.createElement('input');
  volumeInput.type = 'range';
  volumeInput.min = '0';
  volumeInput.max = '100';
  volumeInput.step = '5';
  volumeInput.value = '100';
  volumeInput.className = 'volume-slider';
  volumeInput.setAttribute('aria-label', `Volume de ${peerTitle(peerId)}`);
  if (!VOLUME_SLIDER_SUPPORTED) volumeInput.hidden = true;

  const volumeValue = document.createElement('output');
  volumeValue.className = 'volume-value';
  volumeValue.setAttribute('aria-hidden', 'true');
  volumeValue.textContent = '100%';

  const pauseBtn = document.createElement('button');
  pauseBtn.type = 'button';
  pauseBtn.textContent = 'Pausar';

  const spotlightBtn = document.createElement('button');
  spotlightBtn.type = 'button';
  spotlightBtn.textContent = 'Destacar';

  const fullscreenBtn = document.createElement('button');
  fullscreenBtn.type = 'button';
  fullscreenBtn.textContent = 'Tela cheia';

  const webkitVideo = video as unknown as { webkitEnterFullscreen?: () => void };
  const canFullscreen = Boolean(document.fullscreenEnabled || webkitVideo.webkitEnterFullscreen);
  if (!canFullscreen) fullscreenBtn.hidden = true;

  bar.append(title, soundBtn, volumeInput, volumeValue, pauseBtn, spotlightBtn, fullscreenBtn);
  root.append(video, badge, bar);

  const tile: Tile = {
    root,
    video,
    stream: new MediaStream(),
    badge,
    title,
    soundBtn,
    volumeInput,
    volumeValue,
    lastVolume: 1,
    pauseBtn,
    spotlightBtn,
    peerId,
    streamPeerId,
    pausedByButton: false,
    pausedByVisibility: false,
    userMuted: false,
    autoplayBlocked: false,
    playbackStarted: false,
    reconnecting: false,
  };

  soundBtn.addEventListener('click', () => {
    if (tile.video.muted) {
      unmuteTile(tile);
    } else {
      tile.video.muted = true;
      tile.userMuted = true;
      tile.autoplayBlocked = false;
      syncSound(tile);
    }
  });
  video.addEventListener('volumechange', () => syncSound(tile));

  volumeInput.addEventListener('input', () => {
    const level = Number(volumeInput.value) / 100;
    tile.video.volume = level;
    if (level > 0) {
      tile.lastVolume = level;
      tile.video.muted = false;
      tile.userMuted = false;
      muteOtherTiles(tile);
      if (tile.video.paused) {
        void tile.video
          .play()
          .then(() => {
            if (tile.video.volume !== level || tile.userMuted) {
              syncSound(tile);
              return;
            }
            tile.autoplayBlocked = false;
            syncSound(tile);
          })
          .catch(() => {
            if (tile.video.volume !== level || tile.userMuted) {
              syncSound(tile);
              return;
            }
            tile.video.muted = true;
            tile.userMuted = true;
            tile.autoplayBlocked = true;
            syncSound(tile);
          });
      } else {
        tile.autoplayBlocked = false;
      }
    } else {
      tile.video.muted = true;
      tile.userMuted = true;
      tile.autoplayBlocked = false;
    }
    syncSound(tile);
  });

  pauseBtn.addEventListener('click', () => {
    if (!client) return;
    tile.pausedByButton = !tile.pausedByButton;
    client.setReceiving(streamPeerId, !tile.pausedByButton);
    syncPause(tile);
  });

  spotlightBtn.addEventListener('click', () => toggleSpotlight(tile));

  fullscreenBtn.addEventListener('click', () => {
    if (root.requestFullscreen) {
      void root
        .requestFullscreen()
        .catch(() => showError('Não foi possível abrir em tela cheia neste navegador.'));
    } else {
      webkitVideo.webkitEnterFullscreen?.();
    }
  });

  root.addEventListener('click', (event) => {
    if ((event.target as HTMLElement).closest('button, input, .tile-bar')) return;
    if (tile.video.muted && tile.autoplayBlocked) {
      unmuteTile(tile);
      return;
    }
    toggleSpotlight(tile);
  });
  root.addEventListener('keydown', (event) => {
    if (event.target !== root && event.target !== video) return;
    if (event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    if (tile.video.muted && tile.autoplayBlocked) {
      unmuteTile(tile);
      return;
    }
    toggleSpotlight(tile);
  });

  const fitAspect = () => {
    if (video.videoWidth > 0 && video.videoHeight > 0) {
      video.style.aspectRatio = `${video.videoWidth} / ${video.videoHeight}`;
    }
  };
  video.addEventListener('loadedmetadata', fitAspect);
  video.addEventListener('resize', fitAspect);
  video.addEventListener('playing', () => {
    tile.reconnecting = false;
    if (!video.muted) tile.autoplayBlocked = false;
    updateBadge(tile);
  });
  video.addEventListener('waiting', () => updateBadge(tile));
  video.addEventListener('stalled', () => updateBadge(tile));
  video.addEventListener('canplay', () => updateBadge(tile));

  tiles.set(streamPeerId, tile);
  stage.append(root);
  syncTileNames(tile);
  updateBadge(tile);
  updateEmptyState();
  return tile;
}

function removeTile(streamPeerId: string): void {
  const tile = tiles.get(streamPeerId);
  if (!tile) return;
  const pending = pendingRemovals.get(streamPeerId);
  if (pending) {
    clearTimeout(pending);
    pendingRemovals.delete(streamPeerId);
  }
  const hadFocus = tile.root.contains(document.activeElement);
  tiles.delete(streamPeerId);
  tile.video.srcObject = null;
  tile.root.remove();
  updateEmptyState();
  if (hadFocus) {
    const next = tiles.values().next().value as Tile | undefined;
    if (next) next.root.focus();
    else emptyState.focus();
  }
}

function playWithSound(tile: Tile): void {
  if (tile.playbackStarted) return;
  // Pausado: não consome a primeira tentativa — ela roda ao retomar.
  if (tile.pausedByButton || tile.pausedByVisibility) return;
  tile.playbackStarted = true;

  const anotherAudible = [...tiles.values()].some((other) => other !== tile && !other.video.muted);
  if (tile.userMuted || anotherAudible) {
    tile.video.muted = true;
    void tile.video.play().catch(() => undefined);
    syncSound(tile);
    return;
  }

  // Tentamos com som ligado; se o navegador bloquear (sem gesto recente),
  // caímos para mudo e destacamos o botão de som.
  tile.video.muted = false;
  const attemptVolume = tile.video.volume;
  void tile.video
    .play()
    .then(() => {
      // O usuário pode ter mexido no slider/botão durante o play() pendente:
      // a resolução tardia não pode roubar a intenção dele.
      if (tile.video.muted || tile.userMuted || tile.video.volume !== attemptVolume) {
        syncSound(tile);
        return;
      }
      tile.autoplayBlocked = false;
      muteOtherTiles(tile);
      syncSound(tile);
    })
    .catch(() => {
      if (tile.video.muted || tile.userMuted || tile.video.volume !== attemptVolume) {
        syncSound(tile);
        return;
      }
      tile.video.muted = true;
      tile.autoplayBlocked = true;
      void tile.video.play().catch(() => undefined);
      syncSound(tile);
    });
}

function setInRoom(inRoom: boolean): void {
  document.body.classList.toggle('in-room', inRoom);
  joinBtn.disabled = inRoom;
  leaveBtn.disabled = !inRoom;
  copyLinkBtn.disabled = !inRoom;
  for (const input of [signalingInput, roomInput, nameInput, passwordInput]) {
    input.disabled = inRoom;
  }
  if (inRoom && form.contains(document.activeElement)) {
    leaveBtn.focus();
  }
}

function markInvalid(input: HTMLInputElement, message: string): void {
  input.setAttribute('aria-invalid', 'true');
  input.setAttribute('aria-describedby', 'error-banner');
  showError(message);
  input.focus();
}

function clearInvalid(input: HTMLInputElement): void {
  input.removeAttribute('aria-invalid');
  input.removeAttribute('aria-describedby');
}

function mapErrorMessage(code: string, message: string): string {
  switch (code) {
    case 'INVALID_PASSWORD':
      return 'Senha da sala incorreta ou ausente. Confira a senha e tente de novo.';
    case 'ROOM_ENDED':
      return 'Esta sala foi encerrada. Peça um link ou código novo pra quem transmite.';
    case 'ROOM_FULL':
      return 'Sala cheia (máximo de 7 participantes). Alguém precisa sair ou o transmissor cria outra sala.';
    case 'RATE_LIMITED':
      return 'Muitas tentativas em pouco tempo — aguarde cerca de 1 minuto e tente de novo.';
    case 'SERVER_FULL':
      return 'Servidor cheio no momento. Tente de novo em alguns minutos.';
    case 'UNSUPPORTED_PROTOCOL':
      return 'O servidor de sinalização está desatualizado — avise quem hospeda ele.';
    case 'INVALID_MESSAGE':
      return 'Confira os campos — em especial a senha (4–64 caracteres) — e tente de novo.';
    case 'MEDIA_FAILED':
      return message;
    case 'WEBRTC_NEGOTIATION':
      return `${message} Tente sair e entrar de novo.`;
    default:
      return message;
  }
}

function buildInviteUrl(roomCode: string, signalingUrl: string, displayName: string): string {
  const url = new URL(window.location.href);
  url.search = '';
  url.searchParams.set('room', roomCode);
  if (signalingUrl) url.searchParams.set('signaling', signalingUrl);
  if (displayName) url.searchParams.set('name', displayName);
  if (turnCredentialsUrl) url.searchParams.set('turn', turnCredentialsUrl);
  return url.toString();
}

function applyInvite(paste: InvitePaste): void {
  if (paste.signalingUrl) signalingInput.value = paste.signalingUrl;
  if (paste.roomCode) roomInput.value = paste.roomCode;
  else if (paste.roomQueryRaw) roomInput.value = paste.roomQueryRaw;
  if (paste.displayName) nameInput.value = paste.displayName;
  if (paste.password) passwordInput.value = paste.password;
  if (paste.turnCredentialsUrl) turnCredentialsUrl = paste.turnCredentialsUrl;
}

async function join(): Promise<void> {
  const pasted = parseInvitePaste(roomInput.value);
  if (pasted.signalingUrl || pasted.roomCode || pasted.displayName) applyInvite(pasted);

  const signalingUrl = signalingInput.value.trim();
  if (!isValidSignalingUrl(signalingUrl)) {
    markInvalid(
      signalingInput,
      'Endereço de sinalização inválido. Use algo como wss://seu-servidor (ou ajuste no campo).',
    );
    return;
  }
  const roomCode = normalizeRoomCode(roomInput.value);
  if (!isValidRoomCode(roomCode)) {
    markInvalid(roomInput, 'Código de sala inválido. São 3–20 letras/números, como ABC123.');
    return;
  }
  const password = passwordInput.value.trim();
  if (password && (password.length < 4 || password.length > 64)) {
    markInvalid(
      passwordInput,
      'Senha inválida: use de 4 a 64 caracteres (ou deixe vazio se a sala não tem senha).',
    );
    return;
  }
  for (const input of [signalingInput, roomInput, passwordInput]) clearInvalid(input);

  try {
    sessionStorage.removeItem(`${LEFT_KEY_PREFIX}${roomCode}`);
  } catch {
    // storage indisponível: sem efeito colateral relevante.
  }

  const displayName = sanitizeDisplayName(nameInput.value);

  client?.disconnect();
  showError(null);
  setInRoom(true);
  setStatus('connecting');

  const generation = ++joinGeneration;
  // Credenciais TURN são buscadas em runtime: do próprio servidor de
  // sinalização (mesma fonte do desktop/Android) e do turn-worker, quando
  // configurado. TURN estático embutido no build pode estar expirado; se o
  // runtime trouxer TURN, as entradas TURN antigas do build são descartadas.
  const [signalingIce, workerIce] = await Promise.all([
    fetchSignalingIceServers(signalingUrl),
    turnCredentialsUrl ? fetchRemoteIceServers(turnCredentialsUrl) : Promise.resolve([]),
  ]);
  if (generation !== joinGeneration) return;
  const runtimeIce: IceServerLike[] = [...signalingIce, ...workerIce];
  let iceServers = config.iceServers;
  if (runtimeIce.length > 0) {
    const baseIce = iceServersHaveTurn(runtimeIce)
      ? config.iceServers.filter((server) => !iceServersHaveTurn([{ urls: server.urls }]))
      : config.iceServers;
    iceServers = [...runtimeIce, ...baseIce];
  }

  client = new ViewerClient({
    url: signalingUrl,
    iceServers,
    createSocket: (url) => new WebSocket(url) as unknown as SocketLike,
    createPeerConnection: (iceServers: IceServerLike[]) =>
      new RTCPeerConnection({ iceServers }) as unknown as PeerConnectionLike,
    onStatus: (status, detail) => {
      if (status === 'connected') {
        showError(null);
        storageSet('local', LAST_JOIN_KEY, JSON.stringify({ signalingUrl, roomCode, displayName }));
        try {
          history.replaceState(null, '', buildInviteUrl(roomCode, signalingUrl, displayName));
        } catch {
          // URL não suportada neste contexto (ex.: file://): sem problema.
        }
      }
      if (status === 'error') {
        setInRoom(false);
        if (lastErrorCode === 'INVALID_PASSWORD') {
          passwordInput.focus();
          passwordInput.select();
        }
      }
      setStatus(status, statusMessage(status, detail));
    },
    onError: (code, message) => {
      lastErrorCode = code;
      console.warn('[salinha-web]', code, message);
      showError(mapErrorMessage(code, message));
    },
    onPeers: renderPeers,
    onStream: ({ peerId, streamPeerId, trackEvent }) => {
      const tile = ensureTile(peerId, streamPeerId);

      const pending = pendingRemovals.get(streamPeerId);
      if (pending) {
        clearTimeout(pending);
        pendingRemovals.delete(streamPeerId);
      }
      tile.reconnecting = false;

      // Acumula TODAS as tracks (áudio e vídeo) num MediaStream só do tile:
      // trocar o srcObject a cada ontrack perderia a track anterior quando o
      // navegador entrega uma MediaStream por track.
      const incoming = new Set<MediaStreamTrack>();
      const source = trackEvent.streams[0];
      if (source instanceof MediaStream) {
        for (const t of source.getTracks()) incoming.add(t);
      }
      if (trackEvent.track instanceof MediaStreamTrack) incoming.add(trackEvent.track);
      for (const t of [...tile.stream.getTracks()]) {
        if (t.readyState === 'ended') tile.stream.removeTrack(t);
      }
      for (const t of incoming) {
        if (!tile.stream.getTracks().includes(t)) tile.stream.addTrack(t);
      }
      if (tile.video.srcObject !== tile.stream) {
        tile.video.srcObject = tile.stream;
      }

      if (document.hidden && !tile.pausedByButton && !tile.pausedByVisibility) {
        tile.pausedByVisibility = true;
        syncPause(tile);
      }
      // Nova negociação (reconexão/retry do transmissor) nasce despausada no
      // transmissor: reaplica a pausa efetiva a cada track recebida.
      if (tile.pausedByButton || tile.pausedByVisibility) {
        client?.setReceiving(streamPeerId, false);
      }

      playWithSound(tile);
      updateBadge(tile);
      updateEmptyState();
    },
    onStreamEnded: (_peerId, streamPeerId) => {
      const tile = tiles.get(streamPeerId);
      if (!tile) return;
      if (currentStatus === 'disconnected' || currentStatus === 'connecting') {
        // Queda transitória da sinalização: segura o tile como placeholder
        // por alguns segundos em vez de apagar tudo e piscar a tela.
        if (pendingRemovals.has(streamPeerId)) return;
        tile.reconnecting = true;
        updateBadge(tile);
        const timer = setTimeout(() => {
          pendingRemovals.delete(streamPeerId);
          removeTile(streamPeerId);
        }, 12_000);
        pendingRemovals.set(streamPeerId, timer);
        return;
      }
      removeTile(streamPeerId);
    },
  });

  client.connect({
    roomCode,
    ...(displayName ? { displayName } : {}),
    ...(password ? { password } : {}),
  });
}

function startJoin(): void {
  void join().catch((err: unknown) => {
    showError(err instanceof Error ? err.message : String(err));
    setInRoom(false);
  });
}

form.addEventListener('submit', (event) => {
  event.preventDefault();
  startJoin();
});

leaveBtn.addEventListener('click', () => {
  joinGeneration += 1;
  const roomCode = normalizeRoomCode(roomInput.value);
  if (isValidRoomCode(roomCode)) {
    storageSet('session', `${LEFT_KEY_PREFIX}${roomCode}`, '1');
  }
  client?.disconnect();
  client = null;
  for (const timer of pendingRemovals.values()) clearTimeout(timer);
  pendingRemovals.clear();
  for (const streamPeerId of [...tiles.keys()]) removeTile(streamPeerId);
  renderPeers([]);
  showError(null);
  try {
    history.replaceState(null, '', window.location.pathname);
  } catch {
    // sem histórico manipulável neste contexto.
  }
  setStatus('left');
  setInRoom(false);
  roomInput.focus();
});

copyLinkBtn.addEventListener('click', () => {
  const roomCode = normalizeRoomCode(roomInput.value);
  if (!isValidRoomCode(roomCode)) {
    showError('Entre numa sala primeiro para copiar o link.');
    return;
  }
  const url = buildInviteUrl(
    roomCode,
    signalingInput.value.trim(),
    sanitizeDisplayName(nameInput.value),
  );
  void navigator.clipboard
    ?.writeText(url)
    .then(() => {
      const original = copyLinkBtn.textContent;
      copyLinkBtn.textContent = 'Link copiado!';
      announce('Link da sala copiado');
      setTimeout(() => {
        copyLinkBtn.textContent = original;
      }, 2_000);
    })
    .catch(() => {
      showError(
        'Não foi possível copiar automaticamente — copie o endereço da barra de endereços.',
      );
    });
});

passwordToggleBtn.addEventListener('click', () => {
  const show = passwordInput.type === 'password';
  passwordInput.type = show ? 'text' : 'password';
  passwordToggleBtn.setAttribute('aria-pressed', String(show));
  passwordToggleBtn.setAttribute('aria-label', show ? 'Ocultar senha' : 'Mostrar senha');
  passwordToggleBtn.textContent = show ? 'Ocultar' : 'Mostrar';
  passwordInput.focus();
});

for (const input of [signalingInput, roomInput, passwordInput]) {
  input.addEventListener('input', () => clearInvalid(input));
}

for (const input of [roomInput, signalingInput]) {
  input.addEventListener('paste', (event) => {
    const text = event.clipboardData?.getData('text') ?? '';
    const parsed = parseInvitePaste(text);
    if (Object.keys(parsed).length === 0) return;
    event.preventDefault();
    applyInvite(parsed);
  });
}

// Página escondida: pede para o transmissor pausar o envio (economiza banda
// e bateria); ao voltar, retoma — o transmissor responde com um novo frame-chave.
document.addEventListener('visibilitychange', () => {
  if (!client) return;
  if (document.hidden) {
    for (const tile of tiles.values()) {
      if (!tile.pausedByButton) {
        client.setReceiving(tile.streamPeerId, false);
        tile.pausedByVisibility = true;
        syncPause(tile);
      }
    }
  } else {
    for (const tile of tiles.values()) {
      if (tile.pausedByVisibility) {
        client.setReceiving(tile.streamPeerId, true);
        tile.pausedByVisibility = false;
        syncPause(tile);
        playWithSound(tile);
        if (tile.video.paused) {
          void tile.video.play().catch(() => undefined);
        }
      }
    }
    if (currentStatus === 'disconnected' || currentStatus === 'connecting') {
      client.reconnectNow();
    }
  }
});

window.addEventListener('online', () => {
  if (currentStatus === 'disconnected' || currentStatus === 'connecting') {
    client?.reconnectNow();
  }
});

signalingInput.value = config.signalingUrl;
roomInput.value = config.roomQueryRaw ?? config.roomCode;
nameInput.value = config.displayName;
passwordInput.value = config.password ?? '';

if (config.warnings.length > 0) {
  showError(config.warnings.join(' '));
}

// Link de convite (?room=...): entra direto, sem precisar clicar em "Assistir"
// — a menos que o usuário tenha clicado em Sair nesta aba desde então.
const leftBefore =
  config.roomCode !== '' && storageGet('session', `${LEFT_KEY_PREFIX}${config.roomCode}`) === '1';
if (config.autoJoin && !leftBefore) {
  startJoin();
}
