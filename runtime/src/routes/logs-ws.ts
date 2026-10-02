import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { authorizeSessionUpgrade } from "../handlers/session-upgrade-auth.ts";
import {
  onLogsMessage,
  onLogsOpen,
  type LogsWs,
} from "../handlers/logs-ws.ts";

const unsubs = new WeakMap<object, () => void>();

/** Live session + process log WebSocket. */
export function logsWsRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "logs-ws" }).ws("/v1/sessions/:id/logs/ws", {
    beforeHandle({ request, params, set }) {
      return authorizeSessionUpgrade(
        request,
        params.id,
        deps.token,
        deps.store,
        set,
      );
    },
    open(ws) {
      const unsub = onLogsOpen(
        ws as unknown as LogsWs,
        deps.store,
        deps.logs,
      );
      unsubs.set(ws as object, unsub);
    },
    message(ws, message) {
      onLogsMessage(ws as unknown as LogsWs, message);
    },
    close(ws) {
      const unsub = unsubs.get(ws as object);
      unsub?.();
      unsubs.delete(ws as object);
    },
  });
}
