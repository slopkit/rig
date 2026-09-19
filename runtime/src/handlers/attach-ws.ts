import {
  closeAttachPty,
  openAttachPty,
  writeAttachPty,
} from "../attach.ts";
import type { SessionStore } from "../sessions.ts";
import { accessTokenOk, extractAccessToken } from "../auth.ts";

export type AttachWs = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data: {
    params: { id: string };
    id?: string;
    query?: { raw_secrets?: string; access_token?: string; token?: string };
  };
};

export async function authorizeAttachUpgrade(
  request: Request,
  sessionId: string,
  token: string,
  store: SessionStore,
  set: { status: number },
) {
  const presented = extractAccessToken(request, new URL(request.url));
  if (!accessTokenOk(presented, token)) {
    set.status = 401;
    return { error: "unauthorized" };
  }
  const session = store.get(sessionId) ?? store.getByName(sessionId);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  await store.whenReady(session.id);
  const live = store.get(session.id) ?? session;
  if (
    live.status === "stopped" ||
    live.status === "suspended" ||
    live.status === "failed" ||
    live.status === "creating"
  ) {
    set.status = 409;
    return { error: `cannot attach while session is ${live.status}` };
  }
  return undefined;
}

export function onAttachOpen(ws: AttachWs, store: SessionStore): void {
  const idOrName = ws.data.params.id;
  const session = store.get(idOrName) ?? store.getByName(idOrName);
  if (!session) {
    ws.close(1008, "session gone");
    return;
  }
  void store
    .whenReady(session.id)
    .then(() => openAttachPty(ws, store.get(session.id) ?? session))
    .catch(() => {
      try {
        ws.close(1011, "attach failed");
      } catch {
        /* */
      }
    });
}

export function onAttachMessage(ws: AttachWs, message: unknown): void {
  writeAttachPty(ws, message);
}

export function onAttachClose(ws: AttachWs): void {
  closeAttachPty(ws);
}
