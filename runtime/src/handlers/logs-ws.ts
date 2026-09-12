import type { SessionStore } from "../sessions.ts";
import { accessTokenOk, extractAccessToken } from "../auth.ts";
import {
  readCookie,
  TOKEN_COOKIE,
} from "../web/token-cookie.ts";
import type { LogFrame, SessionLogStore } from "../session-logs.ts";
import { bytesToUtf8 } from "../bytes.ts";
import { LOGS_WS_HEARTBEAT_MS } from "../web/logs-ws-client.ts";

export type LogsWs = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data: { params: { id: string }; id?: string };
};

export function authorizeLogsUpgrade(
  request: Request,
  sessionId: string,
  token: string,
  store: SessionStore,
  set: { status: number },
) {
  const url = new URL(request.url);
  const presented =
    extractAccessToken(request, url) ??
    readCookie(request.headers.get("cookie"), TOKEN_COOKIE);
  if (!accessTokenOk(presented, token)) {
    set.status = 401;
    return { error: "unauthorized" };
  }
  const session = store.get(sessionId) ?? store.getByName(sessionId);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  return undefined;
}

export function logsBacklogPayload(
  logs: SessionLogStore,
  sessionId: string,
): { type: "backlog"; frames: LogFrame[] } {
  return { type: "backlog", frames: logs.backlog(sessionId) };
}

function frameMessage(frame: LogFrame): string {
  return JSON.stringify({ type: "frame", ...frame });
}

/** Reply to Cloudflare-facing application pings. Other messages are ignored. */
export function onLogsMessage(ws: LogsWs, message: unknown): void {
  try {
    const parsed: unknown = JSON.parse(bytesToUtf8(message));
    if (
      parsed &&
      typeof parsed === "object" &&
      (parsed as { type?: unknown }).type === "ping"
    ) {
      ws.send(JSON.stringify({ type: "pong" }));
    }
  } catch {
    /* ignore non-JSON */
  }
}

export { LOGS_WS_HEARTBEAT_MS };

export type LogsWsHeartbeat = {
  heartbeatMs?: number;
  setInterval?: typeof setInterval;
  clearInterval?: typeof clearInterval;
};

/** Send backlog and subscribe to live frames. Returns unsubscribe. */
export function onLogsOpen(
  ws: LogsWs,
  store: SessionStore,
  logs: SessionLogStore,
  heartbeat: LogsWsHeartbeat = {},
): () => void {
  const idOrName = ws.data.params.id;
  const session = store.get(idOrName) ?? store.getByName(idOrName);
  if (!session) {
    ws.close(1008, "session gone");
    return () => {};
  }
  try {
    ws.send(JSON.stringify(logsBacklogPayload(logs, session.id)));
  } catch {
    /* */
  }
  const unsub = logs.subscribe(session.id, (frame) => {
    try {
      ws.send(frameMessage(frame));
    } catch {
      /* */
    }
  });
  const intervalMs = heartbeat.heartbeatMs ?? LOGS_WS_HEARTBEAT_MS;
  const startInterval = heartbeat.setInterval ?? setInterval;
  const stopInterval = heartbeat.clearInterval ?? clearInterval;
  const timer = startInterval(() => {
    try {
      ws.send(JSON.stringify({ type: "ping" }));
    } catch {
      /* */
    }
  }, intervalMs);
  return () => {
    stopInterval(timer);
    unsub();
  };
}
