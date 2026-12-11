import {
  parseServerMessage,
  type ClientMessage,
  type ServerMessage,
} from '@p2p/shared';

export class SignalingClient {
  private ws: WebSocket | null = null;
  private listeners = new Set<(msg: ServerMessage) => void>();
  private closeListeners = new Set<() => void>();

  connect(url: string): Promise<void> {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(url);
      let settled = false;

      ws.onopen = () => {
        this.ws = ws;
        settled = true;
        resolve();
      };

      ws.onerror = () => {
        if (!settled) {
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
        if (this.ws === ws) {
          this.ws = null;
        }
        for (const listener of this.closeListeners) {
          listener();
        }
      };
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

  disconnect(): void {
    if (this.ws) {
      this.ws.close();
      this.ws = null;
    }
  }
}
