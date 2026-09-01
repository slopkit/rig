import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { healthRoutes } from "./health.ts";
import { sessionRoutes } from "./sessions.ts";
import { attachWsRoutes } from "./attach-ws.ts";
import { webRoutes } from "./web.ts";

/** Compose all HTTP + WebSocket route modules. */
export function registerRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "routes" })
    .use(healthRoutes())
    .use(webRoutes(deps))
    .use(attachWsRoutes(deps))
    .use(sessionRoutes(deps));
}
