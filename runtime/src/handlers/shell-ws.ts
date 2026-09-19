import {
  closeShellPty,
  openShellPty,
  writeShellPty,
} from "../attach.ts";
import type { SessionStore } from "../sessions.ts";
import { authorizeAttachUpgrade, type AttachWs } from "./attach-ws.ts";

function rawSecretsFrom(ws: AttachWs): boolean {
  const value = ws.data.query?.raw_secrets;
  return value === "1" || value === "true";
}

export async function authorizeShellUpgrade(
  request: Request,
  sessionId: string,
  token: string,
  store: SessionStore,
  set: { status: number },
) {
  return authorizeAttachUpgrade(request, sessionId, token, store, set);
}

export function onShellOpen(ws: AttachWs, store: SessionStore): void {
  const idOrName = ws.data.params.id;
  const session = store.get(idOrName) ?? store.getByName(idOrName);
  if (!session) {
    ws.close(1008, "session gone");
    return;
  }
  void store
    .whenReady(session.id)
    .then(() =>
      openShellPty(ws, store.get(session.id) ?? session, process.cwd(), rawSecretsFrom(ws)),
    )
    .catch(() => {
      try {
        ws.close(1011, "shell failed");
      } catch {
        /* */
      }
    });
}

export function onShellMessage(ws: AttachWs, message: unknown): void {
  writeShellPty(ws, message);
}

export function onShellClose(ws: AttachWs): void {
  closeShellPty(ws);
}
