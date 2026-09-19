import { describe, expect, test } from "bun:test";
import { openLogsWebSocket } from "../src/web/logs-ws-client.ts";

class FakeSocket {
  static instances: FakeSocket[] = [];
  sent: string[] = [];
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((ev: { data: string }) => void) | null = null;

  constructor(public url: string) {
    FakeSocket.instances.push(this);
  }

  send(data: string) {
    this.sent.push(data);
  }

  close() {
    this.onclose?.();
  }
}

function clock() {
  const timeouts = new Map<number, { fn: () => void }>();
  const intervals = new Map<number, { fn: () => void }>();
  let nextId = 1;
  return {
    timeouts,
    intervals,
    setTimeout: (fn: () => void, _ms?: number) => {
      const id = nextId++;
      timeouts.set(id, { fn });
      return id as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimeout: (id: ReturnType<typeof setTimeout>) => {
      timeouts.delete(id as unknown as number);
    },
    setInterval: (fn: () => void, _ms?: number) => {
      const id = nextId++;
      intervals.set(id, { fn });
      return id as unknown as ReturnType<typeof setInterval>;
    },
    clearInterval: (id: ReturnType<typeof setInterval>) => {
      intervals.delete(id as unknown as number);
    },
    runTimeouts() {
      const due = [...timeouts.values()];
      timeouts.clear();
      for (const item of due) item.fn();
    },
    fireIntervals() {
      for (const item of intervals.values()) item.fn();
    },
  };
}

describe("logs websocket client", () => {
  test("sends an application ping on the heartbeat interval", () => {
    FakeSocket.instances = [];
    const timers = clock();
    const stop = openLogsWebSocket({
      url: "ws://runtime.test/logs",
      WebSocket: FakeSocket,
      onBacklog() {},
      onFrame() {},
      onStatus() {},
      heartbeatMs: 30_000,
      staleMs: 75_000,
      reconnectMs: 2_000,
      clock: timers,
    });
    const ws = FakeSocket.instances[0]!;
    ws.onopen?.();
    expect(ws.sent).toEqual([]);
    timers.fireIntervals();
    expect(ws.sent).toEqual(['{"type":"ping"}']);
    stop();
  });

  test("replies pong to ping and does not treat keepalive as a log frame", () => {
    FakeSocket.instances = [];
    const frames: unknown[] = [];
    const stop = openLogsWebSocket({
      url: "ws://runtime.test/logs",
      WebSocket: FakeSocket,
      onBacklog() {},
      onFrame(msg) {
        frames.push(msg);
      },
      onStatus() {},
    });
    const ws = FakeSocket.instances[0]!;
    ws.onopen?.();
    ws.onmessage?.({ data: '{"type":"ping"}' });
    ws.onmessage?.({ data: '{"type":"pong"}' });
    expect(ws.sent).toEqual(['{"type":"pong"}']);
    expect(frames).toEqual([]);
    stop();
  });

  test("does not reconnect when the socket closes before open", () => {
    FakeSocket.instances = [];
    const timers = clock();
    const statuses: string[] = [];
    const stop = openLogsWebSocket({
      url: "ws://runtime.test/logs",
      WebSocket: FakeSocket,
      onBacklog() {},
      onFrame() {},
      onStatus(status) {
        statuses.push(status);
      },
      reconnectMs: 2_000,
      clock: timers,
    });
    FakeSocket.instances[0]!.onclose?.();
    expect(statuses.at(-1)).toBe(
      "Stream error — check API token in Settings.",
    );
    expect(FakeSocket.instances).toHaveLength(1);
    timers.runTimeouts();
    expect(FakeSocket.instances).toHaveLength(1);
    stop();
  });

  test("reconnects after the socket closes", () => {
    FakeSocket.instances = [];
    const timers = clock();
    const statuses: string[] = [];
    const stop = openLogsWebSocket({
      url: "ws://runtime.test/logs",
      WebSocket: FakeSocket,
      onBacklog() {},
      onFrame() {},
      onStatus(status) {
        statuses.push(status);
      },
      reconnectMs: 2_000,
      clock: timers,
    });
    FakeSocket.instances[0]!.onopen?.();
    FakeSocket.instances[0]!.onclose?.();
    expect(statuses.at(-1)).toBe("Disconnected — retrying…");
    expect(FakeSocket.instances).toHaveLength(1);
    timers.runTimeouts();
    expect(FakeSocket.instances).toHaveLength(2);
    stop();
  });

  test("applies backlog when timers reject a non-Window this", () => {
    FakeSocket.instances = [];
    const original = {
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
      setInterval: globalThis.setInterval,
      clearInterval: globalThis.clearInterval,
    };
    const requireWindow = (self: unknown, name: string) => {
      if (self !== globalThis) {
        throw new TypeError(
          `'${name}' called on an object that does not implement interface Window.`,
        );
      }
    };
    globalThis.setTimeout = function (this: unknown, fn: TimerHandler) {
      requireWindow(this, "setTimeout");
      return 1 as unknown as ReturnType<typeof setTimeout>;
    } as typeof setTimeout;
    globalThis.clearTimeout = function (this: unknown) {
      requireWindow(this, "clearTimeout");
    } as typeof clearTimeout;
    globalThis.setInterval = function (this: unknown, fn: TimerHandler) {
      requireWindow(this, "setInterval");
      return 1 as unknown as ReturnType<typeof setInterval>;
    } as typeof setInterval;
    globalThis.clearInterval = function (this: unknown) {
      requireWindow(this, "clearInterval");
    } as typeof clearInterval;

    const backlog: unknown[] = [];
    try {
      const stop = openLogsWebSocket({
        url: "ws://runtime.test/logs",
        WebSocket: FakeSocket,
        onBacklog(frames) {
          backlog.push(...frames);
        },
        onFrame() {},
        onStatus() {},
      });
      const ws = FakeSocket.instances[0]!;
      expect(() => {
        ws.onopen?.();
        ws.onmessage?.({
          data: '{"type":"backlog","frames":[{"type":"frame","stream":"session"}]}',
        });
      }).not.toThrow();
      stop();
    } finally {
      globalThis.setTimeout = original.setTimeout;
      globalThis.clearTimeout = original.clearTimeout;
      globalThis.setInterval = original.setInterval;
      globalThis.clearInterval = original.clearInterval;
    }
    expect(backlog).toEqual([{ type: "frame", stream: "session" }]);
  });

  test("reconnects when no message arrives before the stale timeout", () => {
    FakeSocket.instances = [];
    const timers = clock();
    const stop = openLogsWebSocket({
      url: "ws://runtime.test/logs",
      WebSocket: FakeSocket,
      onBacklog() {},
      onFrame() {},
      onStatus() {},
      staleMs: 75_000,
      reconnectMs: 2_000,
      clock: timers,
    });
    FakeSocket.instances[0]!.onopen?.();
    expect(FakeSocket.instances).toHaveLength(1);
    timers.runTimeouts();
    expect(FakeSocket.instances).toHaveLength(1);
    timers.runTimeouts();
    expect(FakeSocket.instances).toHaveLength(2);
    stop();
  });
});
