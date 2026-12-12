export type RendererLogLevel = 'info' | 'warn' | 'error';

export interface RendererLogEntry {
  timestamp: string;
  level: RendererLogLevel;
  scope: string;
  message: string;
}

const MAX_ENTRIES = 100;
const MAX_MESSAGE_LENGTH = 500;

const entries: RendererLogEntry[] = [];

function sanitize(text: string): string {
  return text.replace(/\s+/g, ' ').trim().slice(0, MAX_MESSAGE_LENGTH);
}

/** Records a log entry in memory and forwards it to the main-process file log. */
export function logRenderer(level: RendererLogLevel, scope: string, message: string): void {
  const entry: RendererLogEntry = {
    timestamp: new Date().toISOString(),
    level,
    scope: sanitize(scope) || 'ui',
    message: sanitize(message),
  };
  entries.push(entry);
  if (entries.length > MAX_ENTRIES) entries.shift();
  try {
    if (typeof window !== 'undefined') {
      window.electronAPI?.log?.({ level, scope: entry.scope, message: entry.message });
    }
  } catch {
    // Logging must never break the UI flow.
  }
}

export function getRecentRendererLogs(): RendererLogEntry[] {
  return [...entries];
}

export function clearRendererLogs(): void {
  entries.length = 0;
}

export interface DiagnosticsInfo {
  appVersion: string;
  platform: string;
  connectionState: string;
  inRoom: boolean;
  peerCount: number;
  streamingCount: number;
  audioLabel: string;
  signalingHost: string | null;
}

/** Builds a copy-pasteable diagnostics report. Never includes room passwords. */
export function buildDiagnosticsText(info: DiagnosticsInfo): string {
  const lines = [
    'Salinha P2P — diagnóstico',
    `versão: ${info.appVersion || 'desconhecida'}`,
    `plataforma: ${info.platform}`,
    `estado: ${info.connectionState}`,
    `em sala: ${info.inRoom ? 'sim' : 'não'}`,
    `participantes: ${info.peerCount}`,
    `transmitindo: ${info.streamingCount}`,
    `áudio local: ${info.audioLabel || '—'}`,
    `servidor: ${info.signalingHost ?? '—'}`,
    '',
    'logs recentes:',
  ];
  const logs = getRecentRendererLogs();
  if (logs.length === 0) {
    lines.push('(nenhum log registrado)');
  } else {
    for (const entry of logs) {
      lines.push(`${entry.timestamp} [${entry.level}] [${entry.scope}] ${entry.message}`);
    }
  }
  return lines.join('\n');
}
