import {
  parseServerMessage,
  type ClientMessage,
  type ServerMessage,
} from '@p2p/shared';

export interface SignalingClientOptions {
  baseReconnectDelayMs?: number;
  maxReconnectDelayMs?: number;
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
  private url: string | null = null;
  private hasConnectedOnce = false;
  private manualDisconnect = false;
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly baseReconnectDelayMs: number;
  private readonly maxReconnectDelayMs: number;

  private listeners = new Set<(msg: ServerMessage) => void>();
  private closeListeners = new Set<() => void>();
  private reconnectListeners = new Set<() => void>();
  private reconnectingListeners = new Set<(attempt: number, delayMs: number) => void>();

  constructor(options: SignalingClientOptions = {}) {
    this.baseReconnectDelayMs = options.baseReconnectDelayMs ?? DEFAULT_BASE_RECONNECT_DELAY_MS;
    this.maxReconnectDelayMs = options.maxReconnectDelayMs ?? DEFAULT_MAX_RECONNECT_DELAY_MS;
  }

  isConnected(): boolean {
    return this.ws !== null && this.ws.readyState === WebSocket.OPEN;
  }

  connect(url: string): Promise<void> {
    this.url = url;
    this.manualDisconnect = false;
    this.hasConnectedOnce = false;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();

    return new Promise((resolve, reject) => {
      const ws = new WebSocket(url);
      this.connectingWs = ws;
      let settled = false;

      ws.onopen = () => {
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
        settled = true;
        resolve();
      };

      ws.onerror = () => {
        if (!settled) {
          if (this.connectingWs === ws) {
            this.connectingWs = null;
          }
          detachSocketHandlers(ws);
          settled = true;
          reject(new Error(`Não foi possível conectar ao servidor de sinalização (${url}).`));
        }
      };

      ws.onmessage = (event) => {
        if (typeof event.data !== 'string') return;
        const msg = parseServerMessage(event.data);
        if (!msg) return;
        for (const listener of this.listeners) {
          listener(msg);
        }
      };

      ws.onclose = () => {
        if (this.connectingWs === ws) {
          this.connectingWs = null;
        }
        const wasOpenSocket = this.ws === ws;
        if (wasOpenSocket) {
          this.ws = null;
        }
        if (!settled) {
          settled = true;
          reject(new Error(`Não foi possível conectar ao servidor de sinalização (${url}).`));
          return;
        }
        if (this.manualDisconnect) return;
        if (wasOpenSocket) {
          for (const listener of this.closeListeners) {
            listener();
          }
        }
        if (this.hasConnectedOnce) {
          this.scheduleReconnect();
        }
      };
    });
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private scheduleReconnect(): void {
    if (this.manualDisconnect || !this.url || this.reconnectTimer !== null) {
      return;
    }

    const delayMs = Math.min(
      this.maxReconnectDelayMs,
      this.baseReconnectDelayMs * 2 ** this.reconnectAttempt,
    );
    this.reconnectAttempt += 1;

    for (const listener of this.reconnectingListeners) {
      listener(this.reconnectAttempt, delayMs);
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

    ws.onopen = () => {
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
    };

    ws.onerror = () => {
      // onclose will handle cleanup and scheduling the next retry
    };

    ws.onmessage = (event) => {
      if (typeof event.data !== 'string') return;
      const msg = parseServerMessage(event.data);
      if (!msg) return;
      for (const listener of this.listeners) {
        listener(msg);
      }
    };

    ws.onclose = () => {
      if (this.connectingWs === ws) {
        this.connectingWs = null;
      }
      const wasOpenSocket = this.ws === ws;
      if (wasOpenSocket) {
        this.ws = null;
      }
      if (this.manualDisconnect) return;
      if (wasOpenSocket) {
        for (const listener of this.closeListeners) {
          listener();
        }
      }
      this.scheduleReconnect();
    };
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

  disconnect(): void {
    this.manualDisconnect = true;
    this.clearReconnectTimer();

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
}
