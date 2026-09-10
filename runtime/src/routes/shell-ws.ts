import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import type { AttachWs } from "../handlers/attach-ws.ts";
import {
  authorizeShellUpgrade,
  onShellClose,
  onShellMessage,
  onShellOpen,
} from "../handlers/shell-ws.ts";

/** Session shell PTY WebSocket route. */
export function shellWsRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "shell-ws" }).ws("/v1/sessions/:id/shell/ws", {
    beforeHandle({ request, params, set }) {
      return authorizeShellUpgrade(request, params.id, deps.token, deps.store, set);
    },
    open(ws) {
      onShellOpen(ws as unknown as AttachWs, deps.store);
    },
    message(ws, message) {
      onShellMessage(ws as unknown as AttachWs, message);
    },
    close(ws) {
      onShellClose(ws as unknown as AttachWs);
    },
  });
}
