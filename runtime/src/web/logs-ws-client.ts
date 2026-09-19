/** Keep Cloudflare from dropping an idle logs WebSocket (~100s). */

export const LOGS_WS_HEARTBEAT_MS = 30_000;
export const LOGS_WS_STALE_MS = 75_000;
export const LOGS_WS_RECONNECT_MS = 2_000;

export type LogsWebSocket = {
  send: (data: string) => void;
  close: () => void;
  onopen: ((ev?: unknown) => void) | null;
  onclose: ((ev?: unknown) => void) | null;
  onerror: ((ev?: unknown) => void) | null;
  onmessage: ((ev: { data: unknown }) => void) | null;
};

export type LogsWebSocketCtor = new (url: string) => LogsWebSocket;

export type LogsWsClock = {
  setTimeout: typeof setTimeout;
  clearTimeout: typeof clearTimeout;
  setInterval: typeof setInterval;
  clearInterval: typeof clearInterval;
};

export function openLogsWebSocket(opts: {
  url: string;
  WebSocket: LogsWebSocketCtor;
  onBacklog: (frames: unknown[]) => void;
  onFrame: (msg: Record<string, unknown>) => void;
  onStatus: (status: string) => void;
  heartbeatMs?: number;
  staleMs?: number;
  reconnectMs?: number;
  clock?: LogsWsClock;
}): () => void {
  const heartbeatMs = opts.heartbeatMs ?? LOGS_WS_HEARTBEAT_MS;
  const staleMs = opts.staleMs ?? LOGS_WS_STALE_MS;
  const reconnectMs = opts.reconnectMs ?? LOGS_WS_RECONNECT_MS;
  const clock = opts.clock ?? {
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
    setInterval: globalThis.setInterval.bind(globalThis),
    clearInterval: globalThis.clearInterval.bind(globalThis),
  };
  let stopped = false;
  let opened = false;
  let socket: LogsWebSocket | null = null;
  let heartbeat: ReturnType<typeof setInterval> | undefined;
  let stale: ReturnType<typeof setTimeout> | undefined;
  let reconnect: ReturnType<typeof setTimeout> | undefined;

  function clearTimers() {
    if (heartbeat !== undefined) clock.clearInterval(heartbeat);
    if (stale !== undefined) clock.clearTimeout(stale);
    if (reconnect !== undefined) clock.clearTimeout(reconnect);
    heartbeat = undefined;
    stale = undefined;
    reconnect = undefined;
  }

  function armStale() {
    if (stale !== undefined) clock.clearTimeout(stale);
    stale = clock.setTimeout(() => {
      scheduleReconnect();
    }, staleMs);
  }

  function detach() {
    if (!socket) return;
    socket.onopen = null;
    socket.onclose = null;
    socket.onerror = null;
    socket.onmessage = null;
    try {
      socket.close();
    } catch {
      /* already closed */
    }
    socket = null;
  }

  function scheduleReconnect() {
    clearTimers();
    detach();
    if (stopped) return;
    opts.onStatus("Disconnected — retrying…");
    reconnect = clock.setTimeout(() => {
      reconnect = undefined;
      connect();
    }, reconnectMs);
  }

  function connect() {
    clearTimers();
    detach();
    if (stopped) return;
    opened = false;
    socket = new opts.WebSocket(opts.url);
    socket.onopen = () => {
      if (stopped) return;
      opened = true;
      opts.onStatus("Streaming live.");
      heartbeat = clock.setInterval(() => {
        try {
          socket?.send(JSON.stringify({ type: "ping" }));
        } catch {
          /* */
        }
      }, heartbeatMs);
      armStale();
    };
    socket.onclose = () => {
      if (stopped) return;
      if (!opened) {
        opts.onStatus("Stream error — check API token in Settings.");
        return;
      }
      scheduleReconnect();
    };
    socket.onerror = () => {
      if (!stopped) {
        opts.onStatus("Stream error — check API token in Settings.");
      }
    };
    socket.onmessage = (ev) => {
      armStale();
      let msg: { type?: string; frames?: unknown[] };
      try {
        msg = JSON.parse(String(ev.data)) as { type?: string; frames?: unknown[] };
      } catch {
        return;
      }
      if (msg.type === "ping") {
        try {
          socket?.send(JSON.stringify({ type: "pong" }));
        } catch {
          /* */
        }
        return;
      }
      if (msg.type === "pong") return;
      if (msg.type === "backlog" && Array.isArray(msg.frames)) {
        opts.onBacklog(msg.frames);
      } else if (msg.type === "frame") {
        opts.onFrame(msg);
      }
    };
  }

  connect();
  return () => {
    stopped = true;
    clearTimers();
    detach();
  };
}
