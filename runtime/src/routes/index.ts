import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { healthRoutes } from "./health.ts";
import { sessionRoutes } from "./sessions.ts";
import { acpWsRoutes } from "./acp-ws.ts";
import { attachWsRoutes } from "./attach-ws.ts";
import { logsWsRoutes } from "./logs-ws.ts";
import { shellWsRoutes } from "./shell-ws.ts";
import { webRoutes } from "./web.ts";
import { webhookRoutes } from "./webhooks.ts";

/** Compose all HTTP + WebSocket route modules. */
export function registerRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "routes" })
    .use(healthRoutes())
    .use(webRoutes(deps))
    .use(acpWsRoutes(deps))
    .use(attachWsRoutes(deps))
    .use(shellWsRoutes(deps))
    .use(logsWsRoutes(deps))
    .use(sessionRoutes(deps))
    .use(webhookRoutes(deps));
}
