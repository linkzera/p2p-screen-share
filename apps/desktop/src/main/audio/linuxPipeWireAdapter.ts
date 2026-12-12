import { execFile, spawn, type ChildProcess, type ChildProcessByStdio } from 'node:child_process';
import type { Readable } from 'node:stream';
import { promisify } from 'node:util';
import { CaptureWatchdog, appendBoundedStderr } from './captureWatchdog';

export { MAX_CAPTURE_STDERR_CHARS, appendBoundedStderr } from './captureWatchdog';
import {
  isEchoExcludedApp,
  readLinuxAncestorPidsAsync,
  readLinuxCmdlineAsync,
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
const LINK_DEBOUNCE_MS = 350;
const LINK_SAFETY_POLL_MS = 60_000;
export const LINK_INIT_MAX_DELAY_MS = 400;
export const PROC_META_TTL_MS = 30_000;
const LINK_FALLBACK_POLL_MS = 5000;
export const BINARY_CACHE_TTL_MS = 60_000;
export const CAPTURE_STALL_MS = 15_000;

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

    throw new Error(
      'Ferramenta de captura de áudio (parecord ou pw-record) não encontrada no sistema.',
    );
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

  throw new Error(
    'Ferramenta de captura de áudio (pw-record ou parecord) não encontrada no sistema.',
  );
}

export type CaptureStallAction = 'resync-links' | 'kill-and-report';

/**
 * Decides what a capture-watchdog stall means for a spawn. Selective system
 * capture (`pw-record --target 0`, i.e. a `captureNodeName` is set) produces
 * no PCM while no source is linked — PipeWire does not drive an unlinked
 * stream — so silence there is expected idle, not a hang: re-syncing the
 * links lets audio flow as soon as a source appears. Every other mode
 * (parecord monitor, targeted `pw-record`) yields continuous frames even in
 * silence, so a stall there is a real failure worth killing and reporting.
 */
export function resolveCaptureStallAction(params: {
  mode: 'system' | 'app';
  captureNodeName?: string;
}): CaptureStallAction {
  return params.mode === 'system' && params.captureNodeName ? 'resync-links' : 'kill-and-report';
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
  private binaryCache = new Map<string, { value: boolean; expiresAt: number }>();
  private watchdog: CaptureWatchdog | null = null;
  private procMetaCache = new Map<
    number,
    { ancestors: Set<number>; cmdline: string | null; expiresAt: number }
  >();

  private async hasBinary(cmd: string): Promise<boolean> {
    const cached = this.binaryCache.get(cmd);
    if (cached && cached.expiresAt > Date.now()) return cached.value;

    let value: boolean;
    try {
      await execFileAsync(cmd, ['--version'], { env: buildHostToolEnv(), timeout: 2000 });
      value = true;
    } catch {
      value = false;
    }
    this.binaryCache.set(cmd, { value, expiresAt: Date.now() + BINARY_CACHE_TTL_MS });
    return value;
  }

  /** Cached /proc metadata per PID (30s TTL), shared by listSources and graph sync. */
  private async getProcMeta(
    pid: number,
  ): Promise<{ ancestors: Set<number>; cmdline: string | null }> {
    const cached = this.procMetaCache.get(pid);
    if (cached && cached.expiresAt > Date.now()) {
      return { ancestors: cached.ancestors, cmdline: cached.cmdline };
    }
    const [ancestors, cmdline] = await Promise.all([
      readLinuxAncestorPidsAsync(pid),
      readLinuxCmdlineAsync(pid),
    ]);
    this.procMetaCache.set(pid, { ancestors, cmdline, expiresAt: Date.now() + PROC_META_TTL_MS });
    return { ancestors, cmdline };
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
      const { stdout } = await execFileAsync('pactl', ['--format=json', 'list', 'sink-inputs'], {
        env: buildHostToolEnv(),
        timeout: 3000,
        maxBuffer: 4 * 1024 * 1024,
      });
      const parsedApps = parsePactlSinkInputs(stdout);
      // Group by PID first: one /proc lookup per unique process, not per stream.
      const uniquePids = new Set<number>();
      for (const item of parsedApps) {
        if (item.pid && /^\d+$/.test(item.pid)) uniquePids.add(Number(item.pid));
      }
      const metaByPid = new Map<number, { ancestors: Set<number>; cmdline: string | null }>();
      await Promise.all(
        Array.from(uniquePids, async (pid) => {
          metaByPid.set(pid, await this.getProcMeta(pid));
        }),
      );
      apps = parsedApps.filter((item) => {
        const numericPid = item.pid && /^\d+$/.test(item.pid) ? Number(item.pid) : null;
        const meta = numericPid ? metaByPid.get(numericPid) : undefined;
        return !isEchoExcludedApp({
          appName: item.appName,
          binary: item.binary,
          pid: item.pid,
          selfPid: process.pid,
          ancestorPids: meta?.ancestors,
          cmdline: meta?.cmdline ?? null,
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
    let monitorLeftover = '';
    monitor.stdout?.on('data', (chunk: Buffer) => {
      const text = monitorLeftover + chunk.toString('utf8');
      const parts = text.split(/\r?\n/);
      monitorLeftover = parts.pop() ?? '';
      const lines = parts.filter((line) => line.trim().length > 0);
      const hasRelevantAudioEvent = lines.some((line) => {
        if (line.includes(captureNodeName)) return false;
        const lower = line.toLowerCase();
        if (lower.includes('video') || lower.includes('midi') || lower.includes('v4l2')) {
          return false;
        }
        return true;
      });
      if (hasRelevantAudioEvent) {
        scheduleDebouncedSync();
      }
    });
    monitor.on('error', () => {
      if (this.linkMonitorProcess === monitor) {
        this.linkMonitorProcess = null;
      }
    });
    monitor.on('exit', () => {
      if (this.linkMonitorProcess === monitor) {
        this.linkMonitorProcess = null;
        if (generation === this.captureGeneration) {
          // Fall back to polling even if the init poll never found the node
          // (no safety interval installed yet) — otherwise link sync stops.
          if (this.syncPollInterval) clearInterval(this.syncPollInterval);
          this.syncPollInterval = setInterval(() => {
            void this.syncCaptureLinks(captureNodeName, generation);
          }, LINK_FALLBACK_POLL_MS);
        }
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
            const intervalMs = this.linkMonitorProcess
              ? LINK_SAFETY_POLL_MS
              : LINK_FALLBACK_POLL_MS;
            this.syncPollInterval = setInterval(() => {
              void this.syncCaptureLinks(captureNodeName, generation);
            }, intervalMs);
          }
          return;
        }
        if (attempts < LINK_INIT_MAX_ATTEMPTS) {
          this.initPollTimer = setTimeout(
            pollUntilNodeReady,
            Math.min(LINK_INIT_POLL_MS * 2 ** Math.max(0, attempts - 1), LINK_INIT_MAX_DELAY_MS),
          );
          return;
        }
        // The capture node never appeared within the init window (slow
        // pw-record start). Keep polling at the fallback rate instead of
        // abandoning link sync: an unlinked pw-record --target 0 produces
        // no audio at all, and no monitor event guarantees a retry.
        if (!this.syncPollInterval) {
          this.syncPollInterval = setInterval(() => {
            void this.syncCaptureLinks(captureNodeName, generation);
          }, LINK_FALLBACK_POLL_MS);
        }
      });
    };

    this.initPollTimer = setTimeout(
      pollUntilNodeReady,
      Math.min(LINK_INIT_POLL_MS * 2 ** Math.max(0, attempts - 1), LINK_INIT_MAX_DELAY_MS),
    );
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
      let stdout: string;
      try {
        ({ stdout } = await execFileAsync('pw-dump', ['-i', '0'], {
          env,
          timeout: 3000,
          maxBuffer: 16 * 1024 * 1024,
        }));
      } catch {
        // Older pw-dump without -i: retry unflagged (compact dump is an optimization).
        ({ stdout } = await execFileAsync('pw-dump', {
          env,
          timeout: 3000,
          maxBuffer: 16 * 1024 * 1024,
        }));
      }
      if (generation !== this.captureGeneration) return false;

      const graph = parsePipeWireGraph(stdout);
      const activePids = new Set<number>();
      for (const node of graph.nodes) {
        if (node.mediaClass !== 'Stream/Output/Audio') continue;
        if (node.pid && /^\d+$/.test(node.pid)) {
          activePids.add(Number(node.pid));
        }
      }

      await Promise.all(Array.from(activePids, (pid) => this.getProcMeta(pid)));
      if (generation !== this.captureGeneration) return false;

      const plan = computeDesiredSystemLinks(graph, captureNodeName, (node) => {
        const numericPid = node.pid && /^\d+$/.test(node.pid) ? Number(node.pid) : null;
        const meta = numericPid ? this.procMetaCache.get(numericPid) : undefined;

        return isEchoExcludedApp({
          appName: node.appName,
          binary: node.binary,
          nodeName: node.nodeName,
          pid: node.pid,
          selfPid: process.pid,
          ancestorPids: meta?.ancestors,
          cmdline: meta?.cmdline ?? null,
        });
      });

      captureNodeFound = plan.captureNodeFound;
      if (!plan.captureNodeFound) {
        return false;
      }

      if (plan.toRemove.length > 0) {
        await Promise.all(
          plan.toRemove.map((linkId) =>
            execFileAsync('pw-link', ['-d', String(linkId)], {
              env,
              timeout: 2000,
            }).catch(() => {}),
          ),
        );
      }

      if (generation !== this.captureGeneration) return captureNodeFound;

      if (plan.toCreate.length > 0) {
        await Promise.all(
          plan.toCreate.map((pair) =>
            execFileAsync('pw-link', ['-P', String(pair.outputPortId), String(pair.inputPortId)], {
              env,
              timeout: 2000,
            }).catch(() => {}),
          ),
        );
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

    // Set when the watchdog itself terminates this child: its exit must not
    // be reported a second time. pw-record answers SIGTERM by exiting with
    // code 1 (signal === null), so the SIGTERM guard in the exit handler
    // never matches it.
    let stallReported = false;
    const watchdog = new CaptureWatchdog({
      stallMs: CAPTURE_STALL_MS,
      onStall: (wd) => {
        if (this.activeProcess !== child || generation !== this.captureGeneration) {
          return;
        }
        if (
          resolveCaptureStallAction({
            mode: options.mode,
            captureNodeName: caps.captureNodeName,
          }) === 'resync-links' &&
          caps.captureNodeName
        ) {
          // Idle selective capture (no linked source producing frames):
          // re-sync links and grant another stall window instead of
          // killing a healthy pw-record that would resume with the next
          // source. Data arrival resets the window via touch() as usual.
          wd.touch();
          void this.syncCaptureLinks(caps.captureNodeName, generation);
          return;
        }
        stallReported = true;
        onError(new Error(`${command} parou de enviar áudio (timeout de captura).`));
        try {
          child.kill('SIGTERM');
        } catch {
          // Process already gone.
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

      if (stallReported) {
        // Watchdog already reported this termination (and, for app mode,
        // recovery above was still attempted) — don't emit a second,
        // misleading "encerrou (código 1)" error for the SIGTERM answer.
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
    this.watchdog?.stop();
    this.watchdog = null;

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
    this.procMetaCache.clear();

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
