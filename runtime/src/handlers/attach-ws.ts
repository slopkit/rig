import {
  closeAttachPty,
  openAttachPty,
  writeAttachPty,
} from "../attach.ts";
import type { SessionStore } from "../sessions.ts";
import { extractAccessToken } from "../auth.ts";

export type AttachWs = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data: { params: { id: string }; id?: string };
};

export function authorizeAttachUpgrade(
  request: Request,
  sessionId: string,
  token: string,
  store: SessionStore,
  set: { status: number },
) {
  const presented = extractAccessToken(request, new URL(request.url));
  if (!token || presented !== token) {
    set.status = 401;
    return { error: "unauthorized" };
  }
  const session = store.get(sessionId);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  return undefined;
}

export function onAttachOpen(ws: AttachWs, store: SessionStore): void {
  const session = store.get(ws.data.params.id);
  if (!session) {
    ws.close(1008, "session gone");
    return;
  }
  openAttachPty(ws, session);
}

export function onAttachMessage(ws: AttachWs, message: unknown): void {
  writeAttachPty(ws, message);
}

export function onAttachClose(ws: AttachWs): void {
  closeAttachPty(ws);
}
