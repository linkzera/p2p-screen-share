import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { app } from 'electron';

export type LogLevel = 'info' | 'warn' | 'error';

export const MAX_LOG_FILE_BYTES = 1024 * 1024;
const MAX_MESSAGE_LENGTH = 4000;

function sanitizeForLog(text: string): string {
  return text.replace(/[\r\n]+/g, ' ').slice(0, MAX_MESSAGE_LENGTH);
}

function resolveDefaultLogDir(): string {
  try {
    if (app && typeof app.getPath === 'function') {
      // userData is stable across platforms/Electron versions; the dedicated
      // 'logs' path is only created after setAppLogsPath() on some versions.
      return path.join(app.getPath('userData'), 'logs');
    }
  } catch {
    // Fall through to the OS temp directory (e.g. tests or unpackaged runs).
  }
  return path.join(os.tmpdir(), 'salinha-p2p-logs');
}

/**
 * Minimal append-only file logger with single-file rotation. Logging must
 * never throw into callers: every filesystem failure is swallowed.
 * Callers must never pass secrets (passwords, tokens) as messages/meta.
 */
export class FileLogger {
  private readonly dirOverride: string | null;

  constructor(dir: string | null = null) {
    this.dirOverride = dir;
  }

  private resolveDir(): string {
    return this.dirOverride ?? resolveDefaultLogDir();
  }

  private logFilePath(): string {
    return path.join(this.resolveDir(), 'salinha.log');
  }

  log(level: LogLevel, scope: string, message: string, meta?: unknown): void {
    try {
      const dir = this.resolveDir();
      fs.mkdirSync(dir, { recursive: true });
      const file = this.logFilePath();

      try {
        const { size } = fs.statSync(file);
        if (size >= MAX_LOG_FILE_BYTES) {
          const rotated = `${file}.1`;
          try {
            fs.rmSync(rotated, { force: true });
          } catch {
            // Best-effort rotation.
          }
          fs.renameSync(file, rotated);
        }
      } catch {
        // File does not exist yet; append below creates it.
      }

      const metaText =
        meta === undefined
          ? ''
          : ` ${(() => {
              try {
                return JSON.stringify(meta);
              } catch {
                return '[meta não serializável]';
              }
            })()}`;
      const line = `${new Date().toISOString()} [${level}] [${sanitizeForLog(scope)}] ${sanitizeForLog(message)}${sanitizeForLog(metaText)}\n`;
      fs.appendFileSync(file, line, 'utf8');
    } catch {
      // Logging must never crash the app.
    }
  }

  info(scope: string, message: string, meta?: unknown): void {
    this.log('info', scope, message, meta);
  }

  warn(scope: string, message: string, meta?: unknown): void {
    this.log('warn', scope, message, meta);
  }

  error(scope: string, message: string, meta?: unknown): void {
    this.log('error', scope, message, meta);
  }
}

export const appLogger = new FileLogger();
