/**
 * rig runtime — TLS HTTP supervisor entrypoint (Elysia).
 *
 * Env:
 *   RIG_RUNTIME_TOKEN / KIT_RUNTIME_TOKEN  — Bearer token (required)
 *   RIG_RUNTIME_PORT / KIT_RUNTIME_PORT    — default 7443
 *   RIG_TLS_CERT / KIT_TLS_CERT, RIG_TLS_KEY / KIT_TLS_KEY — PEM paths
 *   RIG_RUNTIME_PLAIN / KIT_RUNTIME_PLAIN  — "1" to listen HTTP (TLS terminator)
 *
 * Layout:
 *   app.ts              — createRuntimeApp()
 *   routes/             — Elysia route modules (wiring only)
 *   handlers/           — request/WS business handlers
 *   sessions.ts, acp.ts, attach.ts, auth.ts, backends/
 */
import { createRuntimeApp, store, acpBridge } from "./app.ts";
import { extractAccessToken } from "./auth.ts";
import { listenRuntime } from "./listen.ts";

export { createRuntimeApp, store, acpBridge };
export { extractAccessToken };

if (import.meta.main) {
  await listenRuntime();
}
