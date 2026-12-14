import { parseServerMessage, type ClientMessage, type ServerMessage } from '@p2p/shared';
import { parseSignalingUrl } from './signalingUrl';

export interface SignalingClientOptions {
  baseReconnectDelayMs?: number;
  maxReconnectDelayMs?: number;
  /** Injectable randomness for backoff jitter (tests); must return [0, 1]. */
  random?: () => number;
}

const DEFAULT_BASE_RECONNECT_DELAY_MS = 1000;
const DEFAULT_MAX_RECONNECT_DELAY_MS = 15_000;

function detachSocketHandlers(ws: WebSocket): void {
  ws.onopen = null;
  ws.onerror = null;
  ws.onmessage = null;
  ws.onclose = null;
}

export class SignalingClient {
  private ws: WebSocket | null = null;
  private connectingWs: WebSocket | null = null;
  private pendingConnectReject: ((err: Error) => void) | null = null;
  private url: string | null = null;
  private hasConnectedOnce = false;
  private manualDisconnect = false;
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly baseReconnectDelayMs: number;
  private readonly maxReconnectDelayMs: number;
  private readonly random: () => number;

  private listeners = new Set<(msg: ServerMessage) => void>();
  private closeListeners = new Set<() => void>();
  private reconnectListeners = new Set<() => void>();
  private reconnectingListeners = new Set<(attempt: number, delayMs: number) => void>();

  constructor(options: SignalingClientOptions = {}) {
    this.baseReconnectDelayMs = options.baseReconnectDelayMs ?? DEFAULT_BASE_RECONNECT_DELAY_MS;
    this.maxReconnectDelayMs = options.maxReconnectDelayMs ?? DEFAULT_MAX_RECONNECT_DELAY_MS;
    this.random = options.random ?? Math.random;
  }

  isConnected(): boolean {
    return this.ws !== null && this.ws.readyState === WebSocket.OPEN;
  }

  connect(url: string): Promise<void> {
    const parsed = parseSignalingUrl(url);
    if (!parsed) {
      return Promise.reject(
        new Error(
          'URL de sinalização inválida. Use um endereço ws:// ou wss:// válido (ex.: wss://seu-servidor).',
        ),
      );
    }

    // Tear down any previous socket so a second connect() cannot leak orphans
    // or leave the earlier promise hanging forever.
    this.teardownSockets();
    this.url = parsed.url;
    this.manualDisconnect = false;
    this.hasConnectedOnce = false;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();

    return new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(parsed.url);
      this.connectingWs = ws;
      this.pendingConnectReject = reject;
      const state = { settled: false };

      const settle = (fn: () => void) => {
        if (state.settled) return;
        state.settled = true;
        if (this.pendingConnectReject === reject) {
          this.pendingConnectReject = null;
        }
        fn();
      };

      this.wireSocket(ws, {
        onOpen: () => {
          if (this.connectingWs === ws) {
            this.connectingWs = null;
          }
          if (this.manualDisconnect) {
            detachSocketHandlers(ws);
            ws.close();
            return;
          }
          this.ws = ws;
          this.hasConnectedOnce = true;
          this.reconnectAttempt = 0;
          settle(resolve);
        },
        onEarlyFailure: () =>
          settle(() =>
            reject(
              new Error(`Não foi possível conectar ao servidor de sinalização (${parsed.url}).`),
            ),
          ),
        isInitial: true,
        state,
      });
    });
  }

  private handleMessage = (event: MessageEvent): void => {
    if (typeof event.data !== 'string') return;
    const msg = parseServerMessage(event.data);
    if (!msg) return;
    // Isolate listeners: one throwing handler must not break dispatch to others.
    for (const listener of this.listeners) {
      try {
        listener(msg);
      } catch {
        // Listener errors are contained; the signaling loop must keep flowing.
      }
    }
  };

  private wireSocket(
    ws: WebSocket,
    opts: {
      onOpen: () => void;
      onEarlyFailure?: () => void;
      isInitial: boolean;
      state: { settled: boolean };
    },
  ): void {
    ws.onopen = opts.onOpen;

    ws.onerror = () => {
      if (!opts.state.settled) {
        if (this.connectingWs === ws) {
          this.connectingWs = null;
        }
        detachSocketHandlers(ws);
        opts.onEarlyFailure?.();
      }
    };

    ws.onmessage = this.handleMessage;

    ws.onclose = () => {
      if (this.connectingWs === ws) {
        this.connectingWs = null;
      }
      const wasOpenSocket = this.ws === ws;
      if (wasOpenSocket) {
        this.ws = null;
      }
      if (!opts.state.settled) {
        // Initial connection never opened: surface the failure to the caller
        // and do not schedule automatic reconnect (the caller decides).
        opts.onEarlyFailure?.();
        return;
      }
      if (this.manualDisconnect) return;
      if (wasOpenSocket) {
        for (const listener of this.closeListeners) {
          listener();
        }
      }
      if (opts.isInitial ? this.hasConnectedOnce : true) {
        this.scheduleReconnect();
      }
    };
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  /** Full-ish jitter: delay in [cap/2, cap] to avoid reconnect thundering herd. */
  private computeBackoffDelayMs(): number {
    const cap = Math.min(
      this.maxReconnectDelayMs,
      this.baseReconnectDelayMs * 2 ** this.reconnectAttempt,
    );
    const r = Math.min(1, Math.max(0, this.random()));
    return Math.round(cap / 2 + r * (cap / 2));
  }

  private scheduleReconnect(): void {
    if (this.manualDisconnect || !this.url || this.reconnectTimer !== null) {
      return;
    }

    const delayMs = this.computeBackoffDelayMs();
    this.reconnectAttempt += 1;

    for (const listener of this.reconnectingListeners) {
      listener(this.reconnectAttempt, delayMs);
    }

    if (this.manualDisconnect || !this.url) {
      return;
    }

    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.attemptReconnect();
    }, delayMs);
  }

  private attemptReconnect(): void {
    if (this.manualDisconnect || !this.url) return;

    const ws = new WebSocket(this.url);
    this.connectingWs = ws;
    const state = { settled: true };

    this.wireSocket(ws, {
      isInitial: false,
      state,
      onOpen: () => {
        if (this.connectingWs === ws) {
          this.connectingWs = null;
        }
        if (this.manualDisconnect) {
          detachSocketHandlers(ws);
          ws.close();
          return;
        }
        this.ws = ws;
        this.reconnectAttempt = 0;
        for (const listener of this.reconnectListeners) {
          listener();
        }
      },
    });
  }

  send(msg: ClientMessage): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      throw new Error('Conexão de sinalização não está aberta.');
    }
    this.ws.send(JSON.stringify(msg));
  }

  onMessage(listener: (msg: ServerMessage) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  onClose(listener: () => void): () => void {
    this.closeListeners.add(listener);
    return () => {
      this.closeListeners.delete(listener);
    };
  }

  onReconnect(listener: () => void): () => void {
    this.reconnectListeners.add(listener);
    return () => {
      this.reconnectListeners.delete(listener);
    };
  }

  onReconnecting(listener: (attempt: number, delayMs: number) => void): () => void {
    this.reconnectingListeners.add(listener);
    return () => {
      this.reconnectingListeners.delete(listener);
    };
  }

  private teardownSockets(): void {
    if (this.pendingConnectReject) {
      const reject = this.pendingConnectReject;
      this.pendingConnectReject = null;
      reject(new Error('Conexão de sinalização substituída ou cancelada.'));
    }
    if (this.connectingWs) {
      const connecting = this.connectingWs;
      this.connectingWs = null;
      detachSocketHandlers(connecting);
      connecting.close();
    }
    if (this.ws) {
      const active = this.ws;
      this.ws = null;
      detachSocketHandlers(active);
      active.close();
    }
  }

  disconnect(): void {
    this.manualDisconnect = true;
    this.clearReconnectTimer();
    this.teardownSockets();
  }
}
