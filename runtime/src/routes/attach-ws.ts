import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import {
  authorizeAttachUpgrade,
  onAttachClose,
  onAttachMessage,
  onAttachOpen,
  type AttachWs,
} from "../handlers/attach-ws.ts";

/** Attach PTY WebSocket route. */
export function attachWsRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "attach-ws" }).ws("/v1/sessions/:id/attach/ws", {
    async beforeHandle({ request, params, set }) {
      return authorizeAttachUpgrade(request, params.id, deps.token, deps.store, set);
    },
    open(ws) {
      onAttachOpen(ws as unknown as AttachWs, deps.store);
    },
    message(ws, message) {
      onAttachMessage(ws as unknown as AttachWs, message);
    },
    close(ws) {
      onAttachClose(ws as unknown as AttachWs);
    },
  });
}
