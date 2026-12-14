export interface NavigationOptions {
  isPackaged: boolean;
  appPath?: string;
}

/**
 * Renderer Content-Security-Policy (also declared in index.html; keep both in
 * sync). `blob:` is required by the AudioWorklet PCM processor; `ws:/wss:` in
 * connect-src allows user-configured signaling servers.
 */
export const RENDERER_CSP =
  "default-src 'self'; script-src 'self' blob:; style-src 'self' 'unsafe-inline'; " +
  "img-src 'self' data: blob:; media-src 'self' blob: mediastream:; " +
  "connect-src 'self' ws: wss:; worker-src 'self' blob:; font-src 'self' data:; " +
  "object-src 'none'; base-uri 'self'; form-action 'none'";

/**
 * Only the dev server (unpacked) or the bundled renderer file (packaged) may
 * be navigated to. Everything else is treated as a navigation attempt to block.
 */
export function isAllowedNavigation(url: string, options: NavigationOptions): boolean {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }

  if (!options.isPackaged) {
    const isDevOrigin =
      (parsed.hostname === 'localhost' || parsed.hostname === '127.0.0.1') &&
      parsed.port === '5173';
    return parsed.protocol === 'http:' && isDevOrigin;
  }

  if (parsed.protocol !== 'file:') return false;
  let pathname: string;
  try {
    pathname = decodeURIComponent(parsed.pathname).replace(/\\/g, '/');
  } catch {
    return false;
  }
  if (!pathname.endsWith('/dist/index.html')) return false;
  if (options.appPath) {
    const normalizedRoot = options.appPath.replace(/\\/g, '/').replace(/\/+$/, '');
    const withLeadingSlash = normalizedRoot.startsWith('/')
      ? normalizedRoot
      : `/${normalizedRoot}`;
    return pathname.startsWith(`${withLeadingSlash}/`);
  }
  return true;
}

export interface DisplayMediaSelection {
  videoSourceId: string;
}

export interface DisplayMediaSourceLike {
  id: string;
}

/**
 * Resolves the pre-selected capture source. Returns null when there is no
 * (still valid) selection or the source disappeared — callers must cancel
 * the capture instead of silently falling back to another source.
 */
export function resolveDisplayMediaSource<T extends DisplayMediaSourceLike>(
  sources: readonly T[],
  selection: DisplayMediaSelection | null | undefined,
  opts: { now?: number; expiresAt?: number } = {},
): T | null {
  if (!selection) return null;
  if (opts.expiresAt !== undefined && opts.now !== undefined && opts.now > opts.expiresAt) {
    return null;
  }
  return sources.find((source) => source.id === selection.videoSourceId) ?? null;
}
