import { execFile, spawn, type ChildProcessByStdio } from 'node:child_process';
import { existsSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { Readable, Writable } from 'node:stream';
import { promisify } from 'node:util';
import { app } from 'electron';
import { CaptureWatchdog, appendBoundedStderr } from './captureWatchdog';
import { ECHO_EXCLUDED_APP_TOKENS, isEchoExcludedApp } from './excludedApps';
import type {
  AppAudioSource,
  AudioCaptureAdapter,
  AudioSourcesInfo,
  StartAudioCaptureOptions,
} from './types';

const execFileAsync = promisify(execFile);

export const MIN_PROCESS_LOOPBACK_BUILD = 19041;
export const MAX_WINDOWS_RECONNECT_ATTEMPTS = 3;
export const WINDOWS_RECONNECT_DELAY_MS = 500;
export const WINDOWS_CAPTURE_STALL_MS = 15_000;

export function parseWindowsBuildNumber(release: string): number | null {
  const match = /^\d+\.\d+\.(\d+)/.exec(release.trim());
  if (!match) return null;
  const build = Number(match[1]);
  return Number.isInteger(build) && build >= 0 ? build : null;
}

export function supportsWindowsProcessLoopback(release: string): boolean {
  const build = parseWindowsBuildNumber(release);
  return build !== null && build >= MIN_PROCESS_LOOPBACK_BUILD;
}

export function extractHwndFromVideoSourceId(videoSourceId?: string): string | null {
  if (!videoSourceId) return null;
  const match = /^window:(\d+):/.exec(videoSourceId.trim());
  return match ? match[1]! : null;
}

export function parseWindowsAudioApps(stdout: string): AppAudioSource[] {
  let parsed: unknown;
  try {
    parsed = JSON.parse(stdout);
  } catch {
    return [];
  }

  if (!Array.isArray(parsed)) return [];

  const apps: AppAudioSource[] = [];
  for (const item of parsed) {
    if (typeof item !== 'object' || item === null) continue;
    const record = item as Record<string, unknown>;
    const index =
      typeof record.index === 'number' && Number.isInteger(record.index) ? record.index : null;
    const appName =
      typeof record.appName === 'string' && record.appName.trim().length > 0
        ? record.appName.trim()
        : null;

    if (index === null || index <= 0 || !appName) continue;

    const mediaName = typeof record.mediaName === 'string' ? record.mediaName.trim() : '';
    const pid =
      typeof record.pid === 'string' && record.pid.trim().length > 0
        ? record.pid.trim()
        : String(index);
    const binary =
      typeof record.binary === 'string' && record.binary.trim().length > 0
        ? record.binary.trim()
        : null;
    const hwnds = Array.isArray(record.hwnds)
      ? record.hwnds.filter((h): h is string => typeof h === 'string' && /^\d+$/.test(h))
      : undefined;

    apps.push({
      index,
      appName,
      mediaName,
      pid,
      binary,
      ...(hwnds && hwnds.length > 0 ? { hwnds } : {}),
    });
  }

  return apps;
}

export function buildExcludeAppArgs(): string[] {
  return ECHO_EXCLUDED_APP_TOKENS.flatMap((token) => ['--exclude-app', token]);
}

export function buildWindowsCaptureArgs(
  options: StartAudioCaptureOptions,
  selfPid: number,
): string[] {
  if (options.mode === 'system') {
    return ['--capture-exclude-pid', String(selfPid), ...buildExcludeAppArgs()];
  }

  const pid = options.pid?.trim();
  if (pid && /^\d+$/.test(pid) && Number(pid) > 0) {
    return ['--capture-pid', pid];
  }

  if (
    typeof options.appIndex === 'number' &&
    Number.isInteger(options.appIndex) &&
    options.appIndex > 0
  ) {
    return ['--capture-pid', String(options.appIndex)];
  }

  const hwnd = extractHwndFromVideoSourceId(options.videoSourceId);
  if (hwnd) {
    return ['--capture-hwnd', hwnd];
  }

  throw new Error(
    'Nenhum aplicativo ou janela válido selecionado para captura de áudio no Windows.',
  );
}

function resolveDefaultHelperPath(): string {
  if (app.isPackaged) {
    return path.join(process.resourcesPath, 'bin', 'win-audio-capture.exe');
  }
  return path.resolve(__dirname, '../../../bin/win/win-audio-capture.exe');
}

export class WindowsWasapiAudioAdapter implements AudioCaptureAdapter {
  private activeProcess: ChildProcessByStdio<Writable, Readable, Readable> | null = null;
  private captureGeneration = 0;
  private reconnectTimer: NodeJS.Timeout | null = null;
  private watchdog: CaptureWatchdog | null = null;

  constructor(private readonly helperPathOverride?: string) {}

  private getHelperPath(): string {
    return this.helperPathOverride ?? resolveDefaultHelperPath();
  }

  private canUseProcessLoopback(): boolean {
    return supportsWindowsProcessLoopback(os.release()) && existsSync(this.getHelperPath());
  }

  async listSources(): Promise<AudioSourcesInfo> {
    if (!this.canUseProcessLoopback()) {
      return {
        platform: 'win32',
        captureMethod: 'display-media',
        supportsSystemAudio: true,
        supportsAppIsolation: false,
        defaultSinkName: null,
        apps: [],
      };
    }

    let apps: AppAudioSource[] = [];
    try {
      const { stdout } = await execFileAsync(
        this.getHelperPath(),
        ['--list', '--exclude-pid', String(process.pid), ...buildExcludeAppArgs()],
        {
          timeout: 4000,
          maxBuffer: 4 * 1024 * 1024,
          windowsHide: true,
        },
      );
      apps = parseWindowsAudioApps(stdout).filter(
        (item) =>
          !isEchoExcludedApp({
            appName: item.appName,
            binary: item.binary,
            pid: item.pid,
            selfPid: process.pid,
          }),
      );
    } catch {
      apps = [];
    }

    return {
      platform: 'win32',
      captureMethod: 'pcm-ipc',
      supportsSystemAudio: true,
      supportsAppIsolation: true,
      defaultSinkName: null,
      apps,
    };
  }

  async startCapture(
    options: StartAudioCaptureOptions,
    onChunk: (pcmChunk: Buffer) => void,
    onError: (err: Error) => void,
  ): Promise<void> {
    await this.stopCapture();
    const generation = ++this.captureGeneration;

    if (!this.canUseProcessLoopback()) {
      throw new Error(
        'Captura de áudio por janela requer Windows 10 (build 19041+) e win-audio-capture.exe.',
      );
    }

    this.spawnCaptureProcess(options, onChunk, onError, generation, 0);
  }

  private spawnCaptureProcess(
    options: StartAudioCaptureOptions,
    onChunk: (pcmChunk: Buffer) => void,
    onError: (err: Error) => void,
    generation: number,
    retryCount: number,
  ): void {
    const helperPath = this.getHelperPath();
    const args = buildWindowsCaptureArgs(options, process.pid);

    const child = spawn(helperPath, args, {
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    this.activeProcess = child;

    // Set when the watchdog itself terminates this child: its exit must not
    // be reported a second time once reconnect retries are exhausted.
    let stallReported = false;
    const watchdog = new CaptureWatchdog({
      stallMs: WINDOWS_CAPTURE_STALL_MS,
      onStall: () => {
        if (this.activeProcess === child && generation === this.captureGeneration) {
          stallReported = true;
          onError(new Error('win-audio-capture parou de enviar áudio (timeout de captura).'));
          try {
            child.kill();
          } catch {
            // Process already gone.
          }
        }
      },
    });
    this.watchdog = watchdog;
    watchdog.start();

    let currentRetryCount = retryCount;
    child.stdout.on('data', (chunk: Buffer) => {
      if (this.activeProcess === child && generation === this.captureGeneration) {
        currentRetryCount = 0;
        watchdog.touch();
        onChunk(chunk);
      }
    });

    let stderrBuffer = '';
    child.stderr.on('data', (chunk: Buffer) => {
      stderrBuffer = appendBoundedStderr(stderrBuffer, chunk.toString('utf8'));
    });

    child.on('error', (err) => {
      watchdog.stop();
      if (this.activeProcess === child && generation === this.captureGeneration) {
        this.activeProcess = null;
        onError(err);
      }
    });

    child.on('exit', (code, signal) => {
      watchdog.stop();
      if (this.activeProcess !== child || generation !== this.captureGeneration) {
        return;
      }
      this.activeProcess = null;

      if (signal === 'SIGTERM' || signal === 'SIGKILL') {
        return;
      }

      // Mirror the Linux adapter: briefly retry respawning the helper before
      // surfacing the failure, so transient helper exits do not kill the stream.
      if (currentRetryCount < MAX_WINDOWS_RECONNECT_ATTEMPTS) {
        this.reconnectTimer = setTimeout(() => {
          this.reconnectTimer = null;
          if (generation !== this.captureGeneration) return;
          if (!this.canUseProcessLoopback()) {
            onError(
              new Error(
                'win-audio-capture não está mais disponível para reconectar a captura de áudio.',
              ),
            );
            return;
          }
          this.spawnCaptureProcess(options, onChunk, onError, generation, currentRetryCount + 1);
        }, WINDOWS_RECONNECT_DELAY_MS);
        return;
      }

      if (stallReported) {
        // The watchdog already reported this termination.
        return;
      }

      if (code !== 0 && code !== null) {
        const detail = stderrBuffer.trim();
        onError(
          new Error(
            detail
              ? `win-audio-capture encerrou (código ${code}): ${detail}`
              : `win-audio-capture encerrou com código ${code}.`,
          ),
        );
      } else if (options.mode === 'app') {
        onError(new Error('O fluxo de áudio da janela/aplicativo selecionado foi encerrado.'));
      } else {
        onError(new Error('win-audio-capture encerrou inesperadamente.'));
      }
    });
  }

  async stopCapture(): Promise<void> {
    this.captureGeneration++;
    this.watchdog?.stop();
    this.watchdog = null;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }

    const proc = this.activeProcess;
    this.activeProcess = null;
    if (!proc) return;

    await new Promise<void>((resolve) => {
      const timer = setTimeout(() => {
        try {
          proc.kill();
        } catch {
          // ignore
        }
        resolve();
      }, 600);

      proc.once('exit', () => {
        clearTimeout(timer);
        resolve();
      });

      try {
        proc.stdin.end();
      } catch {
        try {
          proc.kill();
        } catch {
          clearTimeout(timer);
          resolve();
        }
      }
    });
  }
}
