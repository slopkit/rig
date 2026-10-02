import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { authorizeSessionUpgrade } from "../handlers/session-upgrade-auth.ts";
import { onAcpMessage, onAcpOpen, type AcpWs } from "../handlers/acp-ws.ts";

const unsubs = new WeakMap<object, () => void>();

/** Bidirectional ACP over WebSocket for one session. */
export function acpWsRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "acp-ws" }).ws("/v1/sessions/:id/acp/ws", {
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
      const unsub = onAcpOpen(ws as unknown as AcpWs, {
        store: deps.store,
        acp: deps.acp,
      });
      unsubs.set(ws as object, unsub);
    },
    message(ws, message) {
      void onAcpMessage(ws as unknown as AcpWs, {
        store: deps.store,
        acp: deps.acp,
      }, message);
    },
    close(ws) {
      unsubs.get(ws as object)?.();
      unsubs.delete(ws as object);
    },
  });
}
