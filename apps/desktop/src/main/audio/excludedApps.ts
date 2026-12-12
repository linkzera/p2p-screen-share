import fs from 'node:fs';

export const ECHO_EXCLUDED_APP_TOKENS = [
  'discord',
  'vesktop',
  'salinha',
  'vesalinha',
  '@p2pdesktop',
] as const;

export interface ExcludedAppCandidate {
  appName?: string | null;
  binary?: string | null;
  nodeName?: string | null;
  cmdline?: string | null;
  pid?: string | number | null;
  ancestorPids?: ReadonlySet<number>;
  selfPid?: number;
}

const GENERIC_BINARIES = new Set(['electron', 'chromium', 'chrome', 'exe']);
const CMDLINE_EXCLUDED_REGEX =
  /(?:^|[\s/\\=:"'])(discord(?:ptb|canary|development)?|vesktop|salinha(?:-p2p)?|vesalinha|@p2p(?:[/\\])?desktop)(?:[\s/\\."':]|$)/i;

function normalizeIdentifier(value: string | null | undefined): string {
  if (!value) return '';
  const trimmed = value.trim().toLowerCase();
  if (!trimmed) return '';
  const lastSlash = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  const base = lastSlash >= 0 ? trimmed.slice(lastSlash + 1) : trimmed;
  return base.endsWith('.exe') ? base.slice(0, -4) : base;
}

function parseNumericPid(pid: string | number | null | undefined): number | null {
  if (typeof pid === 'number') {
    return Number.isInteger(pid) && pid > 0 ? pid : null;
  }
  if (typeof pid === 'string') {
    const trimmed = pid.trim();
    if (!/^\d+$/.test(trimmed)) return null;
    const parsed = Number(trimmed);
    return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : null;
  }
  return null;
}

/**
 * Parses the parent PID (ppid) from `/proc/<pid>/stat` content.
 * Uses `lastIndexOf(')')` so process names containing spaces or parentheses are handled safely.
 */
export function parseLinuxProcStatPpid(statContent: string): number | null {
  const closeParenIndex = statContent.lastIndexOf(')');
  if (closeParenIndex < 0) return null;

  const afterComm = statContent.slice(closeParenIndex + 1).trim();
  if (!afterComm) return null;

  const fields = afterComm.split(/\s+/);
  // fields[0] is state, fields[1] is ppid
  const ppidStr = fields[1];
  if (!ppidStr || !/^\d+$/.test(ppidStr)) return null;
  const ppid = Number(ppidStr);
  return Number.isSafeInteger(ppid) && ppid > 0 ? ppid : null;
}

/**
 * Walks `/proc/<pid>/stat` up to `maxDepth` levels to collect ancestor PIDs.
 */
export function readLinuxAncestorPids(pid: number, maxDepth = 10): Set<number> {
  const ancestors = new Set<number>();
  if (!Number.isInteger(pid) || pid <= 0) return ancestors;

  let current = pid;
  for (let depth = 0; depth < maxDepth; depth++) {
    try {
      const statContent = fs.readFileSync(`/proc/${current}/stat`, 'utf8');
      const ppid = parseLinuxProcStatPpid(statContent);
      if (!ppid || ppid === current || ancestors.has(ppid)) {
        break;
      }
      ancestors.add(ppid);
      current = ppid;
    } catch {
      break;
    }
  }

  return ancestors;
}

/**
 * Reads `/proc/<pid>/cmdline` and normalizes NUL separators to spaces.
 */
export function readLinuxCmdline(pid: number): string | null {
  if (!Number.isInteger(pid) || pid <= 0) return null;
  try {
    const raw = fs.readFileSync(`/proc/${pid}/cmdline`, 'utf8');
    const normalized = raw.replace(/\0+/g, ' ').trim();
    return normalized.length > 0 ? normalized : null;
  } catch {
    return null;
  }
}

/**
 * Async version of `readLinuxAncestorPids` using `fs.promises.readFile` to avoid
 * blocking the Electron main event loop during PipeWire graph syncs.
 */
export async function readLinuxAncestorPidsAsync(
  pid: number,
  maxDepth = 10,
): Promise<Set<number>> {
  const ancestors = new Set<number>();
  if (!Number.isInteger(pid) || pid <= 0) return ancestors;

  let current = pid;
  for (let depth = 0; depth < maxDepth; depth++) {
    try {
      const statContent = await fs.promises.readFile(`/proc/${current}/stat`, 'utf8');
      const ppid = parseLinuxProcStatPpid(statContent);
      if (!ppid || ppid === current || ancestors.has(ppid)) {
        break;
      }
      ancestors.add(ppid);
      current = ppid;
    } catch {
      break;
    }
  }

  return ancestors;
}

/**
 * Async version of `readLinuxCmdline` using `fs.promises.readFile`.
 */
export async function readLinuxCmdlineAsync(pid: number): Promise<string | null> {
  if (!Number.isInteger(pid) || pid <= 0) return null;
  try {
    const raw = await fs.promises.readFile(`/proc/${pid}/cmdline`, 'utf8');
    const normalized = raw.replace(/\0+/g, ' ').trim();
    return normalized.length > 0 ? normalized : null;
  } catch {
    return null;
  }
}

/**
 * Returns true if the audio source belongs to Discord, Vesktop, Salinha, or our own process tree
 * so it can be automatically excluded to prevent voice/stream echo.
 * Never inspects media/window titles so unrelated browsers playing videos are not muted.
 */
export function isEchoExcludedApp(candidate: ExcludedAppCandidate): boolean {
  const numericPid = parseNumericPid(candidate.pid);
  if (candidate.selfPid !== undefined && candidate.selfPid > 0) {
    if (numericPid === candidate.selfPid || candidate.ancestorPids?.has(candidate.selfPid)) {
      return true;
    }
  }

  const identifiers = [candidate.appName, candidate.binary, candidate.nodeName]
    .map(normalizeIdentifier)
    .filter((id) => id.length > 0);

  for (const id of identifiers) {
    if (ECHO_EXCLUDED_APP_TOKENS.some((token) => id.includes(token))) {
      return true;
    }
  }

  const normalizedBinary = normalizeIdentifier(candidate.binary);
  const isGenericOrEmptyBinary = !normalizedBinary || GENERIC_BINARIES.has(normalizedBinary);

  if (isGenericOrEmptyBinary && candidate.cmdline) {
    if (CMDLINE_EXCLUDED_REGEX.test(candidate.cmdline)) {
      return true;
    }
  }

  return false;
}
