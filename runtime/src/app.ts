import { Elysia } from "elysia";
import { SessionStore } from "./sessions.ts";
import { createAcpBridge } from "./acp.ts";
import type { RuntimeDeps } from "./app/deps.ts";
import { registerRoutes } from "./routes/index.ts";

const defaultStore = new SessionStore();
const defaultAcp = createAcpBridge();

export function createRuntimeApp(opts?: {
  token?: string;
  store?: SessionStore;
}): Elysia {
  const deps: RuntimeDeps = {
    token: opts?.token ?? process.env.KIT_RUNTIME_TOKEN ?? "",
    store: opts?.store ?? defaultStore,
    acp: defaultAcp,
  };

  return new Elysia({
    name: "kit-runtime",
    // PTY attach stays open while idle between keystrokes
    websocket: { idleTimeout: 0 },
  })
    .use(registerRoutes(deps))
    .onError(({ error, set }) => {
      if (set.status === 404) return { error: "not found" };
      return { error: String(error) };
    });
}

export { defaultStore as store, defaultAcp as acpBridge };
