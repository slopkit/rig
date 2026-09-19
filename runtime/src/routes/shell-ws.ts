import { Elysia, t } from "elysia";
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
    query: t.Object({
      access_token: t.Optional(t.String()),
      token: t.Optional(t.String()),
      raw_secrets: t.Optional(t.String()),
    }),
    async beforeHandle({ request, params, set }) {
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
