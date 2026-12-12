import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SignalingClient } from './signalingClient';

class MockWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;

  static instances: MockWebSocket[] = [];

  readyState = MockWebSocket.CONNECTING;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  sent: string[] = [];
  closed = false;

  constructor(public readonly url: string) {
    MockWebSocket.instances.push(this);
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    this.closed = true;
    this.readyState = MockWebSocket.CLOSED;
  }

  simulateOpen(): void {
    this.readyState = MockWebSocket.OPEN;
    this.onopen?.();
  }

  simulateError(): void {
    this.onerror?.();
  }

  simulateClose(): void {
    this.readyState = MockWebSocket.CLOSED;
    this.onclose?.();
  }
}

describe('SignalingClient', () => {
  beforeEach(() => {
    MockWebSocket.instances = [];
    vi.useFakeTimers();
    vi.stubGlobal('WebSocket', MockWebSocket);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('rejects initial connection failure without scheduling reconnect', async () => {
    const client = new SignalingClient({ baseReconnectDelayMs: 500, maxReconnectDelayMs: 2000 });
    const reconnecting = vi.fn();
    client.onReconnecting(reconnecting);

    const connectPromise = client.connect('ws://localhost:8787');
    const ws = MockWebSocket.instances[0]!;
    ws.simulateError();

    await expect(connectPromise).rejects.toThrow('Não foi possível conectar');
    expect(client.isConnected()).toBe(false);

    vi.advanceTimersByTime(5000);
    expect(MockWebSocket.instances).toHaveLength(1);
    expect(reconnecting).not.toHaveBeenCalled();
  });

  it('reconnects with exponential backoff after unexpected disconnect and resets on success', async () => {
    const client = new SignalingClient({
      baseReconnectDelayMs: 1000,
      maxReconnectDelayMs: 3000,
      random: () => 1,
    });
    const onClose = vi.fn();
    const onReconnecting = vi.fn();
    const onReconnect = vi.fn();
    client.onClose(onClose);
    client.onReconnecting(onReconnecting);
    client.onReconnect(onReconnect);

    const connectPromise = client.connect('ws://localhost:8787');
    const ws1 = MockWebSocket.instances[0]!;
    ws1.simulateOpen();
    await connectPromise;
    expect(client.isConnected()).toBe(true);

    // Unexpected drop
    ws1.simulateClose();
    expect(client.isConnected()).toBe(false);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onReconnecting).toHaveBeenNthCalledWith(1, 1, 1000);

    // First reconnect attempt after 1000ms -> fails
    vi.advanceTimersByTime(1000);
    expect(MockWebSocket.instances).toHaveLength(2);
    const ws2 = MockWebSocket.instances[1]!;
    ws2.simulateClose();
    expect(onReconnecting).toHaveBeenNthCalledWith(2, 2, 2000);

    // Second reconnect attempt after 2000ms -> fails
    vi.advanceTimersByTime(2000);
    expect(MockWebSocket.instances).toHaveLength(3);
    const ws3 = MockWebSocket.instances[2]!;
    ws3.simulateClose();
    expect(onReconnecting).toHaveBeenNthCalledWith(3, 3, 3000);

    // Third reconnect attempt after capped 3000ms -> succeeds
    vi.advanceTimersByTime(3000);
    expect(MockWebSocket.instances).toHaveLength(4);
    const ws4 = MockWebSocket.instances[3]!;
    ws4.simulateOpen();

    expect(client.isConnected()).toBe(true);
    expect(onReconnect).toHaveBeenCalledTimes(1);

    // Next drop should reset backoff back to 1000ms
    ws4.simulateClose();
    expect(onReconnecting).toHaveBeenNthCalledWith(4, 1, 1000);
  });

  it('cancels pending reconnect timers and ignores close events on manual disconnect', async () => {
    const client = new SignalingClient({ baseReconnectDelayMs: 1000, maxReconnectDelayMs: 5000 });
    const onClose = vi.fn();
    const onReconnect = vi.fn();
    client.onClose(onClose);
    client.onReconnect(onReconnect);

    const connectPromise = client.connect('ws://localhost:8787');
    const ws1 = MockWebSocket.instances[0]!;
    ws1.simulateOpen();
    await connectPromise;

    ws1.simulateClose();
    expect(onClose).toHaveBeenCalledTimes(1);

    client.disconnect();
    vi.advanceTimersByTime(10_000);

    expect(MockWebSocket.instances).toHaveLength(1);
    expect(onReconnect).not.toHaveBeenCalled();
    expect(client.isConnected()).toBe(false);
  });

  it('applies jitter so the first reconnect delay lands in [cap/2, cap]', async () => {
    const client = new SignalingClient({
      baseReconnectDelayMs: 1000,
      maxReconnectDelayMs: 5000,
      random: () => 0,
    });
    const onReconnecting = vi.fn();
    client.onReconnecting(onReconnecting);

    const connectPromise = client.connect('ws://localhost:8787');
    MockWebSocket.instances[0]!.simulateOpen();
    await connectPromise;

    MockWebSocket.instances[0]!.simulateClose();
    expect(onReconnecting).toHaveBeenCalledWith(1, 500);
    client.disconnect();
  });

  it('rejects the pending connect promise when disconnecting while connecting', async () => {
    const client = new SignalingClient();
    const connectPromise = client.connect('ws://localhost:8787');
    client.disconnect();
    await expect(connectPromise).rejects.toThrow(/cancelada|substituída/);
  });

  it('rejects invalid signaling urls without opening a socket', async () => {
    const client = new SignalingClient();
    await expect(client.connect('http://localhost:8787')).rejects.toThrow(/inválida/);
    await expect(client.connect('ws://user:pass@example.com')).rejects.toThrow(/inválida/);
    expect(MockWebSocket.instances).toHaveLength(0);
  });

  it('rejects the first connect when a second connect supersedes it', async () => {
    const client = new SignalingClient({ random: () => 1 });
    const first = client.connect('ws://localhost:8787');
    const second = client.connect('ws://localhost:8787');
    await expect(first).rejects.toThrow(/substituída|cancelada/);

    const ws2 = MockWebSocket.instances[1]!;
    ws2.simulateOpen();
    await second;
    expect(client.isConnected()).toBe(true);
  });

  it('isolates a throwing message listener from the others', async () => {
    const client = new SignalingClient();
    const good = vi.fn();
    client.onMessage(() => {
      throw new Error('boom');
    });
    client.onMessage(good);

    const connectPromise = client.connect('ws://localhost:8787');
    const ws = MockWebSocket.instances[0]!;
    ws.simulateOpen();
    await connectPromise;

    ws.onmessage?.({
      data: JSON.stringify({ type: 'peer-left', peerId: 'peer-1' }),
    });
    expect(good).toHaveBeenCalledTimes(1);
  });
});
