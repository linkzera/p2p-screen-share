export const DEFAULT_PUBLIC_STUN_ICE_SERVERS = [
  { urls: 'stun:stun.l.google.com:19302' },
  { urls: 'stun:stun.cloudflare.com:3478' },
] as const;

export type IceServerEntry = {
  urls: string | string[];
  username?: string;
  credential?: string;
};

const ALLOWED_URL_PREFIXES = ['stun:', 'turn:', 'turns:'] as const;

function isAllowedIceUrl(url: string): boolean {
  const lower = url.trim().toLowerCase();
  return ALLOWED_URL_PREFIXES.some((prefix) => lower.startsWith(prefix));
}

/** Validates a client-safe ICE/TURN server list (no secrets in logs). */
export function validateIceServersJson(value: unknown): IceServerEntry[] | null {
  if (!Array.isArray(value) || value.length === 0 || value.length > 10) {
    return null;
  }
  const out: IceServerEntry[] = [];
  for (const item of value) {
    if (typeof item !== 'object' || item === null) return null;
    const record = item as Record<string, unknown>;
    const urlsRaw = record.urls;
    let urls: string[];
    if (typeof urlsRaw === 'string') {
      urls = [urlsRaw];
    } else if (Array.isArray(urlsRaw) && urlsRaw.every((u) => typeof u === 'string')) {
      urls = urlsRaw;
    } else {
      return null;
    }
    if (urls.length === 0 || urls.some((u) => !isAllowedIceUrl(u))) {
      return null;
    }
    const username = typeof record.username === 'string' ? record.username : undefined;
    const credential = typeof record.credential === 'string' ? record.credential : undefined;
    if ((username && !credential) || (!username && credential)) {
      return null;
    }
    out.push({ urls: urls.length === 1 ? urls[0]! : urls, username, credential });
  }
  return out;
}

export function iceServersHaveTurn(servers: IceServerEntry[]): boolean {
  for (const entry of servers) {
    const urls = typeof entry.urls === 'string' ? [entry.urls] : entry.urls;
    if (urls.some((url) => url.toLowerCase().startsWith('turn'))) {
      return true;
    }
  }
  return false;
}

export function parseIceServersJson(raw: string): IceServerEntry[] | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    return validateIceServersJson(JSON.parse(trimmed) as unknown);
  } catch {
    return null;
  }
}
