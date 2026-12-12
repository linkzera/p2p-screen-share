import { execFile, spawn, type ChildProcess, type ChildProcessByStdio } from 'node:child_process';
import type { Readable } from 'node:stream';
import { promisify } from 'node:util';
import {
  isEchoExcludedApp,
  readLinuxAncestorPids,
  readLinuxCmdline,
} from './excludedApps';
import { parsePactlSinkInputs } from './pactlParser';
import { computeDesiredSystemLinks, parsePipeWireGraph } from './pipewireGraph';
import type {
  AppAudioSource,
  AudioCaptureAdapter,
  AudioSourcesInfo,
  StartAudioCaptureOptions,
} from './types';

const execFileAsync = promisify(execFile);

const MAX_APP_RECONNECT_ATTEMPTS = 5;
const APP_RECONNECT_DELAY_MS = 500;
const LINK_INIT_POLL_MS = 50;
const LINK_INIT_MAX_ATTEMPTS = 20;
const LINK_DEBOUNCE_MS = 120;
const LINK_SAFETY_POLL_MS = 2000;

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
  captureNodeName?: string;
}

/**
 * Selects the best Linux capture command and arguments for system monitor or isolated app capture.
 */
export function buildLinuxCaptureCommand(params: LinuxCaptureCommandParams): {
  command: string;
  args: string[];
} {
  if (params.mode === 'system') {
    if (params.hasPwRecord && params.captureNodeName) {
      return {
        command: 'pw-record',
        args: [
          '--raw',
          '--format=f32',
          '--rate=48000',
          '--channels=2',
          '--latency=20ms',
          '--target',
          '0',
          '-P',
          `node.name=${params.captureNodeName}`,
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
  private linkMonitorProcess: ChildProcess | null = null;
  private reconnectTimer: NodeJS.Timeout | null = null;
  private initPollTimer: NodeJS.Timeout | null = null;
  private syncDebounceTimer: NodeJS.Timeout | null = null;
  private syncPollInterval: NodeJS.Timeout | null = null;
  private syncInFlight = false;
  private syncPending = false;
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
      apps = parsePactlSinkInputs(stdout).filter((item) => {
        const numericPid = item.pid && /^\d+$/.test(item.pid) ? Number(item.pid) : null;
        return !isEchoExcludedApp({
          appName: item.appName,
          binary: item.binary,
          pid: item.pid,
          selfPid: process.pid,
          ancestorPids: numericPid ? readLinuxAncestorPids(numericPid) : undefined,
          cmdline: numericPid ? readLinuxCmdline(numericPid) : null,
        });
      });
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

    const [defaultSink, hasParecord, hasPwRecord, hasPwDump, hasPwLink] = await Promise.all([
      options.mode === 'system' ? this.getDefaultSink() : Promise.resolve(null),
      this.hasBinary('parecord'),
      this.hasBinary('pw-record'),
      options.mode === 'system' ? this.hasBinary('pw-dump') : Promise.resolve(false),
      options.mode === 'system' ? this.hasBinary('pw-link') : Promise.resolve(false),
    ]);

    if (generation !== this.captureGeneration) {
      return;
    }

    const useSelectiveSystemLinks =
      options.mode === 'system' && hasPwRecord && hasPwDump && hasPwLink;
    const captureNodeName = useSelectiveSystemLinks
      ? `salinha-p2p-sys-${process.pid}-${generation}`
      : undefined;

    this.spawnCaptureProcess(
      options,
      { defaultSink, hasParecord, hasPwRecord, captureNodeName },
      generation,
      0,
      onChunk,
      onError,
    );

    if (captureNodeName) {
      this.startSelectiveLinkSync(captureNodeName, generation);
    }
  }

  private startSelectiveLinkSync(captureNodeName: string, generation: number): void {
    const scheduleDebouncedSync = () => {
      if (generation !== this.captureGeneration || this.syncDebounceTimer) return;
      this.syncDebounceTimer = setTimeout(() => {
        this.syncDebounceTimer = null;
        void this.syncCaptureLinks(captureNodeName, generation);
      }, LINK_DEBOUNCE_MS);
    };

    const monitor = spawn('pw-link', ['-m', '-o'], {
      env: buildHostToolEnv(),
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    this.linkMonitorProcess = monitor;
    monitor.stdout?.on('data', () => {
      scheduleDebouncedSync();
    });
    monitor.on('error', () => {
      if (this.linkMonitorProcess === monitor) {
        this.linkMonitorProcess = null;
      }
    });
    monitor.on('exit', () => {
      if (this.linkMonitorProcess === monitor) {
        this.linkMonitorProcess = null;
      }
    });

    let attempts = 0;
    const pollUntilNodeReady = () => {
      if (generation !== this.captureGeneration) return;
      attempts++;
      void this.syncCaptureLinks(captureNodeName, generation).then((found) => {
        if (generation !== this.captureGeneration) return;
        if (found) {
          if (!this.syncPollInterval) {
            this.syncPollInterval = setInterval(() => {
              void this.syncCaptureLinks(captureNodeName, generation);
            }, LINK_SAFETY_POLL_MS);
          }
          return;
        }
        if (attempts < LINK_INIT_MAX_ATTEMPTS) {
          this.initPollTimer = setTimeout(pollUntilNodeReady, LINK_INIT_POLL_MS);
        }
      });
    };

    this.initPollTimer = setTimeout(pollUntilNodeReady, LINK_INIT_POLL_MS);
  }

  private async syncCaptureLinks(captureNodeName: string, generation: number): Promise<boolean> {
    if (generation !== this.captureGeneration) return false;
    if (this.syncInFlight) {
      this.syncPending = true;
      return false;
    }

    this.syncInFlight = true;
    let captureNodeFound = false;

    try {
      const env = buildHostToolEnv();
      const { stdout } = await execFileAsync('pw-dump', {
        env,
        timeout: 3000,
        maxBuffer: 16 * 1024 * 1024,
      });
      if (generation !== this.captureGeneration) return false;

      const graph = parsePipeWireGraph(stdout);
      const ancestorCache = new Map<number, Set<number>>();
      const cmdlineCache = new Map<number, string | null>();

      const plan = computeDesiredSystemLinks(graph, captureNodeName, (node) => {
        const numericPid = node.pid && /^\d+$/.test(node.pid) ? Number(node.pid) : null;
        let ancestorPids: Set<number> | undefined;
        let cmdline: string | null = null;

        if (numericPid) {
          ancestorPids = ancestorCache.get(numericPid);
          if (!ancestorPids) {
            ancestorPids = readLinuxAncestorPids(numericPid);
            ancestorCache.set(numericPid, ancestorPids);
          }
          if (!cmdlineCache.has(numericPid)) {
            cmdlineCache.set(numericPid, readLinuxCmdline(numericPid));
          }
          cmdline = cmdlineCache.get(numericPid) ?? null;
        }

        return isEchoExcludedApp({
          appName: node.appName,
          binary: node.binary,
          nodeName: node.nodeName,
          pid: node.pid,
          selfPid: process.pid,
          ancestorPids,
          cmdline,
        });
      });

      captureNodeFound = plan.captureNodeFound;
      if (!plan.captureNodeFound) {
        return false;
      }

      for (const linkId of plan.toRemove) {
        if (generation !== this.captureGeneration) return captureNodeFound;
        await execFileAsync('pw-link', ['-d', String(linkId)], {
          env,
          timeout: 2000,
        }).catch(() => {});
      }

      for (const pair of plan.toCreate) {
        if (generation !== this.captureGeneration) return captureNodeFound;
        await execFileAsync(
          'pw-link',
          ['-P', String(pair.outputPortId), String(pair.inputPortId)],
          { env, timeout: 2000 },
        ).catch(() => {});
      }
    } catch {
      // Transient pw-dump/pw-link failures are retried by monitor/safety poll
    } finally {
      this.syncInFlight = false;
      if (this.syncPending && generation === this.captureGeneration) {
        this.syncPending = false;
        void this.syncCaptureLinks(captureNodeName, generation);
      }
    }

    return captureNodeFound;
  }

  private spawnCaptureProcess(
    options: StartAudioCaptureOptions,
    caps: {
      defaultSink: string | null;
      hasParecord: boolean;
      hasPwRecord: boolean;
      captureNodeName?: string;
    },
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
      captureNodeName: caps.captureNodeName,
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
    if (this.initPollTimer) {
      clearTimeout(this.initPollTimer);
      this.initPollTimer = null;
    }
    if (this.syncDebounceTimer) {
      clearTimeout(this.syncDebounceTimer);
      this.syncDebounceTimer = null;
    }
    if (this.syncPollInterval) {
      clearInterval(this.syncPollInterval);
      this.syncPollInterval = null;
    }
    this.syncInFlight = false;
    this.syncPending = false;

    const monitor = this.linkMonitorProcess;
    this.linkMonitorProcess = null;
    if (monitor) {
      try {
        monitor.kill('SIGTERM');
      } catch {
        // ignore
      }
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
