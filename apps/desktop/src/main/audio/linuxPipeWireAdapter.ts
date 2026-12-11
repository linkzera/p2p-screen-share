import { execFile, spawn, type ChildProcessByStdio } from 'node:child_process';
import type { Readable } from 'node:stream';
import { promisify } from 'node:util';
import { parsePactlSinkInputs } from './pactlParser';
import type {
  AudioCaptureAdapter,
  AudioSourcesInfo,
  StartAudioCaptureOptions,
} from './types';

const execFileAsync = promisify(execFile);

export class LinuxPipeWireAudioAdapter implements AudioCaptureAdapter {
  private activeProcess: ChildProcessByStdio<null, Readable, Readable> | null = null;

  async listSources(): Promise<AudioSourcesInfo> {
    let defaultSinkName: string | null = null;
    try {
      const { stdout } = await execFileAsync('pactl', ['get-default-sink'], { timeout: 3000 });
      const trimmed = stdout.trim();
      if (trimmed.length > 0) {
        defaultSinkName = trimmed;
      }
    } catch {
      defaultSinkName = null;
    }

    let apps: AudioSourcesInfo['apps'] = [];
    try {
      const { stdout } = await execFileAsync(
        'pactl',
        ['--format=json', 'list', 'sink-inputs'],
        { timeout: 3000, maxBuffer: 4 * 1024 * 1024 },
      );
      apps = parsePactlSinkInputs(stdout);
    } catch {
      apps = [];
    }

    return {
      platform: 'linux',
      supportsSystemAudio: defaultSinkName !== null,
      supportsAppIsolation: true,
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

    const targetArgs: string[] = [];

    if (options.mode === 'system') {
      const { stdout } = await execFileAsync('pactl', ['get-default-sink'], { timeout: 3000 });
      const defaultSink = stdout.trim();
      if (!defaultSink) {
        throw new Error('Dispositivo de saída padrão (default sink) não encontrado no PipeWire.');
      }
      targetArgs.push('-d', `${defaultSink}.monitor`);
    } else if (options.mode === 'app') {
      if (
        typeof options.appIndex !== 'number' ||
        !Number.isInteger(options.appIndex) ||
        options.appIndex < 0
      ) {
        throw new Error('Índice de aplicativo inválido para captura isolada.');
      }
      targetArgs.push('--monitor-stream', String(options.appIndex));
    }

    const args = [
      '--raw',
      '--format=float32le',
      '--rate=48000',
      '--channels=2',
      '--latency-msec=20',
      ...targetArgs,
    ];

    const child = spawn('parecord', args, {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    this.activeProcess = child;

    child.stdout.on('data', (chunk: Buffer) => {
      if (this.activeProcess === child) {
        onChunk(chunk);
      }
    });

    let stderrBuffer = '';
    child.stderr.on('data', (chunk: Buffer) => {
      stderrBuffer += chunk.toString('utf8');
    });

    child.on('error', (err) => {
      if (this.activeProcess === child) {
        this.activeProcess = null;
        onError(err);
      }
    });

    child.on('exit', (code, signal) => {
      if (this.activeProcess === child) {
        this.activeProcess = null;
        if (code !== 0 && code !== null && signal !== 'SIGTERM' && signal !== 'SIGKILL') {
          onError(new Error(`parecord encerrou (código ${code}): ${stderrBuffer.trim()}`));
        }
      }
    });
  }

  async stopCapture(): Promise<void> {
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
