import { execFile, spawn, type ChildProcessByStdio } from 'node:child_process';
import type { Readable } from 'node:stream';
import { promisify } from 'node:util';
import { parsePactlSinkInputs } from './pactlParser';
import type {
  AppAudioSource,
  AudioCaptureAdapter,
  AudioSourcesInfo,
  StartAudioCaptureOptions,
} from './types';

const execFileAsync = promisify(execFile);

const MAX_APP_RECONNECT_ATTEMPTS = 5;
const APP_RECONNECT_DELAY_MS = 500;

/**
 * Strips AppImage-injected library paths so host audio binaries (`pactl`, `parecord`,
 * `pw-record`) resolve system PipeWire/PulseAudio libraries cleanly.
 */
export function buildHostToolEnv(env: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  const nextEnv: NodeJS.ProcessEnv = { ...env };
  const appDir = env.APPDIR;
  const ldLibraryPath = env.LD_LIBRARY_PATH;

  if (appDir && ldLibraryPath) {
    const filtered = ldLibraryPath
      .split(':')
      .filter((entry) => entry.length > 0 && entry !== appDir && !entry.startsWith(`${appDir}/`));

    if (filtered.length > 0) {
      nextEnv.LD_LIBRARY_PATH = filtered.join(':');
    } else {
      delete nextEnv.LD_LIBRARY_PATH;
    }
  }

  return nextEnv;
}

export interface LinuxCaptureCommandParams {
  mode: 'system' | 'app';
  appIndex?: number;
  defaultSink: string | null;
  hasParecord: boolean;
  hasPwRecord: boolean;
}

/**
 * Selects the best Linux capture command and arguments for system monitor or isolated app capture.
 */
export function buildLinuxCaptureCommand(params: LinuxCaptureCommandParams): {
  command: string;
  args: string[];
} {
  if (params.mode === 'system') {
    if (params.hasParecord) {
      return {
        command: 'parecord',
        args: [
          '--raw',
          '--format=float32le',
          '--rate=48000',
          '--channels=2',
          '--latency-msec=20',
          '-d',
          '@DEFAULT_MONITOR@',
        ],
      };
    }

    if (params.hasPwRecord) {
      if (!params.defaultSink) {
        throw new Error('Dispositivo de saída padrão (default sink) não encontrado no PipeWire.');
      }
      return {
        command: 'pw-record',
        args: [
          '--raw',
          '--format=f32',
          '--rate=48000',
          '--channels=2',
          '--latency=20ms',
          '-P',
          'stream.capture.sink=true',
          '--target',
          params.defaultSink,
          '-',
        ],
      };
    }

    throw new Error('Ferramenta de captura de áudio (parecord ou pw-record) não encontrada no sistema.');
  }

  if (
    typeof params.appIndex !== 'number' ||
    !Number.isInteger(params.appIndex) ||
    params.appIndex < 0
  ) {
    throw new Error('Índice de aplicativo inválido para captura isolada.');
  }

  if (params.hasPwRecord) {
    return {
      command: 'pw-record',
      args: [
        '--raw',
        '--format=f32',
        '--rate=48000',
        '--channels=2',
        '--latency=20ms',
        '-P',
        'stream.capture.sink=true',
        '--target',
        String(params.appIndex),
        '-',
      ],
    };
  }

  if (params.hasParecord) {
    return {
      command: 'parecord',
      args: [
        '--raw',
        '--format=float32le',
        '--rate=48000',
        '--channels=2',
        '--latency-msec=20',
        '--monitor-stream',
        String(params.appIndex),
      ],
    };
  }

  throw new Error('Ferramenta de captura de áudio (pw-record ou parecord) não encontrada no sistema.');
}

/**
 * Finds a replacement stream index when an application recreates its PipeWire sink-input.
 */
export function findReplacementAppStream(
  apps: AppAudioSource[],
  hint: { pid?: string | null; binary?: string | null; appName?: string },
): AppAudioSource | undefined {
  const pid = hint.pid?.trim();
  if (pid) {
    const byPid = apps.find((app) => app.pid === pid);
    if (byPid) return byPid;
  }

  const binary = hint.binary?.trim().toLowerCase();
  if (binary) {
    const byBinary = apps.find((app) => app.binary?.trim().toLowerCase() === binary);
    if (byBinary) return byBinary;
  }

  const appName = hint.appName?.trim().toLowerCase();
  if (appName) {
    const byName = apps.find((app) => app.appName.trim().toLowerCase() === appName);
    if (byName) return byName;
  }

  return undefined;
}

export class LinuxPipeWireAudioAdapter implements AudioCaptureAdapter {
  private activeProcess: ChildProcessByStdio<null, Readable, Readable> | null = null;
  private reconnectTimer: NodeJS.Timeout | null = null;
  private captureGeneration = 0;
  private binaryCache = new Map<string, boolean>();

  private async hasBinary(cmd: string): Promise<boolean> {
    const cached = this.binaryCache.get(cmd);
    if (cached !== undefined) return cached;

    try {
      await execFileAsync(cmd, ['--version'], { env: buildHostToolEnv(), timeout: 2000 });
      this.binaryCache.set(cmd, true);
      return true;
    } catch {
      this.binaryCache.set(cmd, false);
      return false;
    }
  }

  private async getDefaultSink(): Promise<string | null> {
    const env = buildHostToolEnv();
    try {
      const { stdout } = await execFileAsync('pactl', ['get-default-sink'], { env, timeout: 3000 });
      const trimmed = stdout.trim();
      if (trimmed.length > 0) {
        return trimmed;
      }
    } catch {
      // Fallback to `pactl info` below
    }

    try {
      const { stdout } = await execFileAsync('pactl', ['info'], { env, timeout: 3000 });
      const match = /^Default Sink:\s*(.+)$/m.exec(stdout);
      const trimmed = match?.[1]?.trim();
      return trimmed && trimmed.length > 0 ? trimmed : null;
    } catch {
      return null;
    }
  }

  async listSources(): Promise<AudioSourcesInfo> {
    const [defaultSinkName, hasParecord, hasPwRecord] = await Promise.all([
      this.getDefaultSink(),
      this.hasBinary('parecord'),
      this.hasBinary('pw-record'),
    ]);

    let apps: AudioSourcesInfo['apps'] = [];
    try {
      const { stdout } = await execFileAsync(
        'pactl',
        ['--format=json', 'list', 'sink-inputs'],
        { env: buildHostToolEnv(), timeout: 3000, maxBuffer: 4 * 1024 * 1024 },
      );
      apps = parsePactlSinkInputs(stdout);
    } catch {
      apps = [];
    }

    return {
      platform: 'linux',
      captureMethod: 'pcm-ipc',
      supportsSystemAudio: defaultSinkName !== null && (hasParecord || hasPwRecord),
      supportsAppIsolation: hasPwRecord || hasParecord,
      defaultSinkName,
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

    const [defaultSink, hasParecord, hasPwRecord] = await Promise.all([
      options.mode === 'system' ? this.getDefaultSink() : Promise.resolve(null),
      this.hasBinary('parecord'),
      this.hasBinary('pw-record'),
    ]);

    if (generation !== this.captureGeneration) {
      return;
    }

    this.spawnCaptureProcess(
      options,
      { defaultSink, hasParecord, hasPwRecord },
      generation,
      0,
      onChunk,
      onError,
    );
  }

  private spawnCaptureProcess(
    options: StartAudioCaptureOptions,
    caps: { defaultSink: string | null; hasParecord: boolean; hasPwRecord: boolean },
    generation: number,
    retryCount: number,
    onChunk: (pcmChunk: Buffer) => void,
    onError: (err: Error) => void,
  ): void {
    const { command, args } = buildLinuxCaptureCommand({
      mode: options.mode,
      appIndex: options.appIndex,
      defaultSink: caps.defaultSink,
      hasParecord: caps.hasParecord,
      hasPwRecord: caps.hasPwRecord,
    });

    const child = spawn(command, args, {
      env: buildHostToolEnv(),
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    this.activeProcess = child;

    let currentRetryCount = retryCount;
    child.stdout.on('data', (chunk: Buffer) => {
      if (this.activeProcess === child && generation === this.captureGeneration) {
        currentRetryCount = 0;
        onChunk(chunk);
      }
    });

    let stderrBuffer = '';
    child.stderr.on('data', (chunk: Buffer) => {
      stderrBuffer += chunk.toString('utf8');
    });

    child.on('error', (err) => {
      if (this.activeProcess === child && generation === this.captureGeneration) {
        this.activeProcess = null;
        onError(err);
      }
    });

    child.on('exit', (code, signal) => {
      if (this.activeProcess !== child || generation !== this.captureGeneration) {
        return;
      }
      this.activeProcess = null;

      if (signal === 'SIGTERM' || signal === 'SIGKILL') {
        return;
      }

      const canRecoverAppStream =
        options.mode === 'app' &&
        currentRetryCount < MAX_APP_RECONNECT_ATTEMPTS &&
        Boolean(options.pid || options.binary || options.appName);

      if (canRecoverAppStream) {
        this.reconnectTimer = setTimeout(() => {
          this.reconnectTimer = null;
          if (generation !== this.captureGeneration) return;
          void this.tryReconnectAppStream(
            options,
            caps,
            generation,
            currentRetryCount + 1,
            onChunk,
            onError,
          );
        }, APP_RECONNECT_DELAY_MS);
        return;
      }

      if (code !== 0 && code !== null) {
        onError(new Error(`${command} encerrou (código ${code}): ${stderrBuffer.trim()}`));
      } else if (options.mode === 'app') {
        onError(new Error('O fluxo de áudio do aplicativo selecionado foi encerrado.'));
      }
    });
  }

  private async tryReconnectAppStream(
    options: StartAudioCaptureOptions,
    caps: { defaultSink: string | null; hasParecord: boolean; hasPwRecord: boolean },
    generation: number,
    nextRetryCount: number,
    onChunk: (pcmChunk: Buffer) => void,
    onError: (err: Error) => void,
  ): Promise<void> {
    if (generation !== this.captureGeneration) return;

    const info = await this.listSources();
    if (generation !== this.captureGeneration) return;

    const replacement = findReplacementAppStream(info.apps, {
      pid: options.pid,
      binary: options.binary,
      appName: options.appName,
    });

    if (replacement) {
      this.spawnCaptureProcess(
        {
          ...options,
          appIndex: replacement.index,
          appName: replacement.appName,
          binary: replacement.binary,
          pid: replacement.pid,
        },
        caps,
        generation,
        nextRetryCount,
        onChunk,
        onError,
      );
      return;
    }

    if (nextRetryCount >= MAX_APP_RECONNECT_ATTEMPTS) {
      onError(new Error('O fluxo de áudio do aplicativo selecionado foi encerrado.'));
      return;
    }

    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (generation !== this.captureGeneration) return;
      void this.tryReconnectAppStream(
        options,
        caps,
        generation,
        nextRetryCount + 1,
        onChunk,
        onError,
      );
    }, APP_RECONNECT_DELAY_MS);
  }

  async stopCapture(): Promise<void> {
    this.captureGeneration++;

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
          proc.kill('SIGKILL');
        } catch {
          // ignore
        }
        resolve();
      }, 800);

      proc.once('exit', () => {
        clearTimeout(timer);
        resolve();
      });

      try {
        proc.kill('SIGTERM');
      } catch {
        clearTimeout(timer);
        resolve();
      }
    });
  }
}
