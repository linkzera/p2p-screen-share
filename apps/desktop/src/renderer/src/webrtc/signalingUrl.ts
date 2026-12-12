export interface ParsedSignalingUrl {
  url: string;
  hostname: string;
  isSecure: boolean;
  isLocalhost: boolean;
}

const MAX_URL_LENGTH = 512;
const LOCALHOST_NAMES = new Set(['localhost', '127.0.0.1', '::1']);

function isLocalhostHostname(hostname: string): boolean {
  const host = hostname.toLowerCase();
  return LOCALHOST_NAMES.has(host) || host.startsWith('127.') || host.endsWith('.localhost');
}

/**
 * Validates a user-typed signaling URL. Only `ws:`/`wss:` without embedded
 * credentials are accepted. `isSecure` is true for `wss:` or local hosts.
 */
export function parseSignalingUrl(raw: string): ParsedSignalingUrl | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > MAX_URL_LENGTH) return null;

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }

  if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') return null;
  if (!parsed.hostname) return null;
  if (parsed.username || parsed.password) return null;

  const isLocalhost = isLocalhostHostname(parsed.hostname);
  const url =
    parsed.pathname === '/' && !parsed.search && !parsed.hash
      ? `${parsed.protocol}//${parsed.host}`
      : parsed.href;

  return {
    url,
    hostname: parsed.hostname,
    isLocalhost,
    isSecure: parsed.protocol === 'wss:' || isLocalhost,
  };
}

export function assertValidSignalingUrl(raw: string): ParsedSignalingUrl {
  const parsed = parseSignalingUrl(raw);
  if (!parsed) {
    throw new Error(
      'URL de sinalização inválida. Use um endereço ws:// ou wss:// válido (ex.: wss://seu-servidor).',
    );
  }
  return parsed;
}
