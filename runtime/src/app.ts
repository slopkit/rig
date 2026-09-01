import { Elysia } from "elysia";
import { SessionStore } from "./sessions.ts";
import { createAcpBridge } from "./acp.ts";
import type { RuntimeDeps } from "./app/deps.ts";
import { registerRoutes } from "./routes/index.ts";

/** Shared deps used by the default app export (avoid orphan singletons). */
const defaultDeps: RuntimeDeps = {
  token: process.env.RIG_RUNTIME_TOKEN ?? process.env.KIT_RUNTIME_TOKEN ?? "",
  store: new SessionStore(),
  acp: createAcpBridge(),
};

export function createRuntimeApp(opts?: {
  token?: string;
  store?: SessionStore;
  acp?: ReturnType<typeof createAcpBridge>;
  procRoot?: string;
}): Elysia {
  const deps: RuntimeDeps = {
    token: opts?.token ?? defaultDeps.token,
    store: opts?.store ?? defaultDeps.store,
    acp: opts?.acp ?? defaultDeps.acp,
    procRoot: opts?.procRoot,
  };

  return new Elysia({
    name: "rig-runtime",
    // PTY attach stays open while idle between keystrokes
    websocket: { idleTimeout: 0 },
  })
    .use(registerRoutes(deps))
    .onError(({ error, set }) => {
      if (set.status === 404) return { error: "not found" };
      return { error: String(error) };
    });
}

export const store = defaultDeps.store;
export const acpBridge = defaultDeps.acp;
