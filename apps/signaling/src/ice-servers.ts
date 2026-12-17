import {
  DEFAULT_PUBLIC_STUN_ICE_SERVERS,
  iceServersHaveTurn,
  parseIceServersJson,
  validateIceServersJson,
  type IceServerEntry,
} from '@p2p/shared';

const ROTATION_INTERVAL_MS = 24 * 60 * 60 * 1000;
const METERED_CREDENTIAL_EXPIRY_SECS = 172_800; // 48h (overlap with 24h rotation)
const ICE_CACHE_TTL_MS = 12 * 60 * 60 * 1000;

type MeteredCredentialResponse = {
  username?: string;
  password?: string;
  apiKey?: string;
};

type CachedIceServers = {
  servers: IceServerEntry[];
  fetchedAt: number;
  expiresAt: number;
};

let cache: CachedIceServers | null = null;
let inFlight: Promise<IceServerEntry[]> | null = null;
let credentialInFlight: Promise<string> | null = null;
let rotatingCredential: {
  apiKey: string;
  createdAt: number;
  expiresAt: number;
} | null = null;

function envTrim(name: string): string | undefined {
  const v = process.env[name]?.trim();
  return v ? v : undefined;
}

function meteredConfigured(): boolean {
  return Boolean(
    envTrim('METERED_APP_NAME') && (envTrim('METERED_SECRET_KEY') || envTrim('METERED_API_KEY')),
  );
}

function defaultStunOnly(): IceServerEntry[] {
  return DEFAULT_PUBLIC_STUN_ICE_SERVERS.map((entry) => ({ ...entry }));
}

async function fetchMeteredIceServers(appName: string, apiKey: string): Promise<IceServerEntry[]> {
  const url = `https://${appName}.metered.live/api/v1/turn/credentials?apiKey=${encodeURIComponent(apiKey)}`;
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(`Metered credentials fetch failed (${res.status})`);
  }
  const body = (await res.json()) as unknown;
  const parsed = validateIceServersJson(body);
  if (!parsed) {
    throw new Error('Metered credentials response is not a valid ICE server list');
  }
  return parsed;
}

async function ensureRotatingCredentialApiKey(appName: string, secretKey: string): Promise<string> {
  const now = Date.now();
  if (rotatingCredential && rotatingCredential.expiresAt > now + ROTATION_INTERVAL_MS / 2) {
    return rotatingCredential.apiKey;
  }
  if (credentialInFlight) {
    return credentialInFlight;
  }

  credentialInFlight = (async () => {
    const createUrl = `https://${appName}.metered.live/api/v1/turn/credential?secretKey=${encodeURIComponent(secretKey)}`;
    const res = await fetch(createUrl, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        expiryInSeconds: METERED_CREDENTIAL_EXPIRY_SECS,
        label: 'salinha-signaling',
      }),
    });
    if (!res.ok) {
      throw new Error(`Metered credential create failed (${res.status})`);
    }
    const json = (await res.json()) as MeteredCredentialResponse;
    const apiKey = json.apiKey?.trim();
    if (!apiKey) {
      throw new Error('Metered credential create response missing apiKey');
    }
    rotatingCredential = {
      apiKey,
      createdAt: now,
      expiresAt: now + ROTATION_INTERVAL_MS,
    };
    return apiKey;
  })().finally(() => {
    credentialInFlight = null;
  });

  return credentialInFlight;
}

async function resolveIceServersUncached(): Promise<IceServerEntry[]> {
  const staticJson = envTrim('ICE_SERVERS_JSON');
  if (staticJson) {
    const parsed = parseIceServersJson(staticJson);
    if (parsed) {
      return parsed;
    }
  }

  const appName = envTrim('METERED_APP_NAME');
  const secretKey = envTrim('METERED_SECRET_KEY');
  const apiKey = envTrim('METERED_API_KEY');

  if (appName && secretKey) {
    const credentialApiKey = await ensureRotatingCredentialApiKey(appName, secretKey);
    return fetchMeteredIceServers(appName, credentialApiKey);
  }

  if (appName && apiKey) {
    return fetchMeteredIceServers(appName, apiKey);
  }

  return defaultStunOnly();
}

function cacheResolvedServers(servers: IceServerEntry[], now: number): void {
  const hasTurn = iceServersHaveTurn(servers);
  if (hasTurn || !meteredConfigured()) {
    cache = {
      servers,
      fetchedAt: now,
      expiresAt: now + (hasTurn ? ICE_CACHE_TTL_MS : ROTATION_INTERVAL_MS / 2),
    };
  }
}

/** Returns ICE servers for `GET /api/ice-servers` (cached; stale TURN on Metered errors). */
export async function getIceServersForClients(): Promise<IceServerEntry[]> {
  const now = Date.now();
  if (cache && cache.expiresAt > now) {
    return cache.servers;
  }
  const stale = cache?.servers;

  if (!inFlight) {
    inFlight = resolveIceServersUncached()
      .then((servers) => {
        cacheResolvedServers(servers, now);
        return servers;
      })
      .catch((err: unknown) => {
        const staleAgeMs = cache ? now - cache.fetchedAt : Number.POSITIVE_INFINITY;
        const staleTurnOk =
          stale &&
          stale.length > 0 &&
          iceServersHaveTurn(stale) &&
          staleAgeMs < METERED_CREDENTIAL_EXPIRY_SECS * 1000;
        if (staleTurnOk) {
          return stale;
        }
        if (meteredConfigured()) {
          throw err;
        }
        return defaultStunOnly();
      })
      .finally(() => {
        inFlight = null;
      });
  }
  return inFlight;
}

/** Test helper: clear in-memory cache and rotating credential state. */
export function resetIceServersCacheForTests(): void {
  cache = null;
  inFlight = null;
  credentialInFlight = null;
  rotatingCredential = null;
}
