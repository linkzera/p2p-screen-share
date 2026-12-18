import { isValidRoomCode, normalizeRoomCode, sanitizeDisplayName } from '@p2p/shared';
import type { IceServerLike } from './viewerClient.js';

export const DEFAULT_SIGNALING_URL = 'ws://127.0.0.1:8787';

/** STUN padrão (grátis/ilimitado no Cloudflare; espelha os defaults do desktop). */
export const DEFAULT_ICE_SERVERS: IceServerLike[] = [
  {
    urls: [
      'stun:stun.cloudflare.com:3478',
      'stun:stun.l.google.com:19302',
      'stun:stun1.l.google.com:19302',
    ],
  },
];

/** Valores lembrados de um join bem-sucedido anterior (nunca a senha). */
export interface RememberedJoin {
  signalingUrl?: string;
  roomCode?: string;
  displayName?: string;
}

export interface WebConfig {
  signalingUrl: string;
  roomCode: string;
  /** Código bruto vindo da query (mesmo inválido), para o usuário corrigir. */
  roomQueryRaw?: string;
  /** A query trouxe um código de sala válido: entrar automaticamente. */
  autoJoin: boolean;
  displayName: string;
  password?: string;
  iceServers: IceServerLike[];
  /**
   * Endpoint que devolve `{ iceServers: [...] }` com credenciais TURN curtas
   * (ex.: Worker Cloudflare). O token-mestre nunca vai para o bundle: fica no
   * servidor que gera as credenciais.
   */
  turnCredentialsUrl?: string;
  /** Problemas detectados nos parâmetros do link, para mostrar ao usuário. */
  warnings: string[];
}

type EnvLike = Record<string, string | undefined>;

export function isValidSignalingUrl(raw: string): boolean {
  try {
    const url = new URL(raw.trim());
    // Userinfo/fragmento: o construtor WebSocket rejeita; barra aqui com mensagem própria.
    return (
      (url.protocol === 'ws:' || url.protocol === 'wss:') &&
      url.hostname.length > 0 &&
      !url.username &&
      !url.password &&
      !url.hash
    );
  } catch {
    return false;
  }
}

function isValidTurnCredentialsUrl(raw: string): boolean {
  try {
    const url = new URL(raw.trim());
    return (
      (url.protocol === 'https:' || url.protocol === 'http:') &&
      url.hostname.length > 0 &&
      !url.username &&
      !url.password &&
      !url.hash
    );
  } catch {
    return false;
  }
}

/**
 * Endpoint HTTP(S) de ICE servers do servidor de sinalização: mesmo contrato
 * do desktop/Android (`GET /api/ice-servers`), que renova credenciais TURN no
 * servidor. Aceita ws:// e wss://.
 */
export function iceServersHttpUrlForSignaling(signalingUrl: string): string | null {
  try {
    const url = new URL(signalingUrl.trim());
    if ((url.protocol !== 'ws:' && url.protocol !== 'wss:') || !url.hostname) return null;
    const scheme = url.protocol === 'wss:' ? 'https:' : 'http:';
    const base = new URL(`${scheme}//${url.host}`);
    base.pathname = `${url.pathname.replace(/\/+$/, '')}/api/ice-servers`;
    return base.toString();
  } catch {
    return null;
  }
}

/**
 * Busca credenciais TURN curtas de um endpoint próprio (turn-worker ou
 * `/api/ice-servers` do signaling). Aceita `{ iceServers: [...] }` e também
 * um array cru. Timeout curto e qualquer falha (rede, status, formato)
 * retornam [] — o viewer segue com os ICE servers estáticos; TURN é reforço.
 */
export async function fetchRemoteIceServers(
  url: string,
  timeoutMs = 4_000,
): Promise<IceServerLike[]> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(url, {
      headers: { accept: 'application/json' },
      signal: controller.signal,
    });
    if (!res.ok) return [];
    const data: unknown = await res.json();
    if (typeof data !== 'object' || data === null) return [];
    const list = Array.isArray(data) ? data : (data as { iceServers?: unknown }).iceServers;
    if (!Array.isArray(list)) return [];
    return list
      .map(parseIceServerEntry)
      .filter((server): server is IceServerLike => server !== null);
  } catch {
    return [];
  } finally {
    clearTimeout(timer);
  }
}

/** Busca os ICE servers (STUN/TURN) do próprio servidor de sinalização. */
export async function fetchSignalingIceServers(
  signalingUrl: string,
  timeoutMs = 4_000,
): Promise<IceServerLike[]> {
  const url = iceServersHttpUrlForSignaling(signalingUrl);
  if (!url) return [];
  return fetchRemoteIceServers(url, timeoutMs);
}

function firstValidUrl(candidates: Array<string | null | undefined>): string {
  for (const candidate of candidates) {
    if (candidate && isValidSignalingUrl(candidate)) return candidate.trim();
  }
  return DEFAULT_SIGNALING_URL;
}

function isValidIceUrl(url: string): boolean {
  const lower = url.trim().toLowerCase();
  return lower.startsWith('stun:') || lower.startsWith('turn:') || lower.startsWith('turns:');
}

function parseIceServerEntry(entry: unknown): IceServerLike | null {
  if (typeof entry !== 'object' || entry === null) return null;
  const record = entry as Record<string, unknown>;
  const urlsRaw = record.urls;
  const urls =
    typeof urlsRaw === 'string'
      ? [urlsRaw]
      : Array.isArray(urlsRaw)
        ? urlsRaw.filter(
            (url): url is string =>
              typeof url === 'string' && url.trim().length > 0 && isValidIceUrl(url),
          )
        : [];
  if (typeof urlsRaw === 'string' && !isValidIceUrl(urlsRaw)) return null;
  if (urls.length === 0) return null;
  const server: IceServerLike = { urls };
  if (typeof record.username === 'string' && record.username.length > 0) {
    server.username = record.username;
  }
  if (typeof record.credential === 'string' && record.credential.length > 0) {
    server.credential = record.credential;
  }
  return server;
}

/**
 * Mesmo formato do `VITE_ICE_SERVERS` do desktop/Android
 * (`[{ urls, username?, credential? }]`). Entradas válidas são mantidas e o
 * STUN padrão é acrescentado; JSON inválido cai só no padrão.
 */
export function parseIceServersJson(raw: string | undefined): IceServerLike[] {
  if (!raw?.trim()) return DEFAULT_ICE_SERVERS;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return DEFAULT_ICE_SERVERS;
    const servers = parsed
      .map(parseIceServerEntry)
      .filter((server): server is IceServerLike => server !== null);
    return servers.length > 0 ? [...servers, ...DEFAULT_ICE_SERVERS] : DEFAULT_ICE_SERVERS;
  } catch {
    return DEFAULT_ICE_SERVERS;
  }
}

export interface InvitePaste {
  signalingUrl?: string;
  roomCode?: string;
  roomQueryRaw?: string;
  displayName?: string;
  password?: string;
  turnCredentialsUrl?: string;
}

/**
 * Aceita colar um link de convite completo (ou uma query string solta) num
 * campo do formulário e extrai os parâmetros; um código solto (com espaços)
 * vira só o campo da sala. Retorna {} quando nada aproveitável foi achado.
 */
export function parseInvitePaste(text: string): InvitePaste {
  const trimmed = text.trim();
  if (!trimmed) return {};

  let params: URLSearchParams | null = null;
  try {
    params = new URL(trimmed).searchParams;
  } catch {
    if (trimmed.includes('=')) {
      params = new URLSearchParams(trimmed.startsWith('?') ? trimmed.slice(1) : trimmed);
    }
  }

  if (!params) {
    const code = normalizeRoomCode(trimmed.replace(/\s+/g, ''));
    return code ? { roomCode: code, roomQueryRaw: code } : {};
  }

  const out: InvitePaste = {};
  const signaling = params.get('signaling');
  if (signaling && isValidSignalingUrl(signaling)) out.signalingUrl = signaling.trim();

  const roomRaw = params.get('room');
  if (roomRaw) {
    const normalized = normalizeRoomCode(roomRaw);
    out.roomQueryRaw = normalized;
    if (isValidRoomCode(normalized)) out.roomCode = normalized;
  }

  const name = sanitizeDisplayName(params.get('name') ?? '');
  if (name) out.displayName = name;

  const password = (params.get('password') ?? '').trim();
  if (password.length >= 4 && password.length <= 64) out.password = password;

  const turn = params.get('turn');
  if (turn && isValidTurnCredentialsUrl(turn)) out.turnCredentialsUrl = turn.trim();

  return out;
}

/**
 * Resolve a configuração do viewer. Precedências:
 * - sinalização: `?signaling=` > lembrado (último join ok) > `VITE_SIGNALING_URL` > localhost;
 * - sala: `?room=` válido > lembrada; nome: `?name=` > lembrado.
 * Parâmetros presentes mas inválidos geram `warnings` (nada falha em silêncio).
 */
export function resolveWebConfig(
  env: EnvLike,
  search: string,
  remembered?: RememberedJoin,
): WebConfig {
  const params = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  const warnings: string[] = [];

  const signalingRaw = params.get('signaling');
  if (signalingRaw && !isValidSignalingUrl(signalingRaw)) {
    warnings.push('O endereço de sinalização do link era inválido e foi ignorado.');
  }
  const signalingUrl = firstValidUrl([
    signalingRaw,
    remembered?.signalingUrl,
    env.VITE_SIGNALING_URL,
  ]);

  const roomRaw = params.get('room');
  const normalizedQueryRoom = roomRaw ? normalizeRoomCode(roomRaw) : '';
  const queryRoomValid = normalizedQueryRoom !== '' && isValidRoomCode(normalizedQueryRoom);
  if (roomRaw && !queryRoomValid) {
    warnings.push('O código da sala do link era inválido — confira o campo e tente de novo.');
  }
  const rememberedRoom = remembered?.roomCode ? normalizeRoomCode(remembered.roomCode) : '';
  const roomCode = queryRoomValid
    ? normalizedQueryRoom
    : rememberedRoom && isValidRoomCode(rememberedRoom)
      ? rememberedRoom
      : '';

  const displayName =
    sanitizeDisplayName(params.get('name') ?? '') ||
    sanitizeDisplayName(remembered?.displayName ?? '');

  const passwordRaw = params.get('password') ?? '';
  const passwordTrimmed = passwordRaw.trim();
  let password: string | undefined;
  if (passwordRaw) {
    if (passwordTrimmed.length >= 4 && passwordTrimmed.length <= 64) {
      password = passwordTrimmed;
    } else {
      warnings.push('A senha do link tinha tamanho inválido (use 4–64 caracteres) e foi ignorada.');
    }
  }

  const turnQuery = params.get('turn');
  if (turnQuery && !isValidTurnCredentialsUrl(turnQuery)) {
    warnings.push('O endereço de TURN do link era inválido e foi ignorado.');
  }
  // Query inválida não bloqueia o fallback válido do build (como a sinalização).
  const turnRaw = [turnQuery, env.VITE_TURN_CREDENTIALS_URL].find(
    (candidate) => candidate && isValidTurnCredentialsUrl(candidate),
  );

  return {
    signalingUrl,
    roomCode,
    ...(roomRaw ? { roomQueryRaw: normalizedQueryRoom } : {}),
    autoJoin: queryRoomValid,
    displayName,
    ...(password ? { password } : {}),
    iceServers: parseIceServersJson(env.VITE_ICE_SERVERS),
    ...(turnRaw && isValidTurnCredentialsUrl(turnRaw)
      ? { turnCredentialsUrl: turnRaw.trim() }
      : {}),
    warnings,
  };
}
