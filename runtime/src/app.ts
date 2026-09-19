import { Elysia } from "elysia";
import { SessionStore, setActiveSessionStore } from "./sessions.ts";
import { createAcpBridge, setAcpBridge, type RunHarnessFn } from "./acp.ts";
import type { RuntimeDeps } from "./app/deps.ts";
import { registerRoutes } from "./routes/index.ts";
import {
  getSessionLogStore,
  setSessionLogStore,
  type SessionLogStore,
} from "./session-logs.ts";
import { createLoginTicketStore, type LoginTicketStore } from "./web/login-tickets.ts";
import type { StartAgentOption } from "./web/start-agents.ts";

/** Shared deps used by the default app export (avoid orphan singletons). */
const defaultLogs = getSessionLogStore();
const defaultAcp = createAcpBridge({ logs: defaultLogs });
setAcpBridge(defaultAcp);
const defaultDeps: RuntimeDeps = {
  token: process.env.RIG_RUNTIME_TOKEN ?? process.env.KIT_RUNTIME_TOKEN ?? "",
  store: new SessionStore(),
  logs: defaultLogs,
  acp: defaultAcp,
  loginTickets: createLoginTicketStore(),
};

export function createRuntimeApp(opts?: {
  token?: string;
  store?: SessionStore;
  acp?: ReturnType<typeof createAcpBridge>;
  logs?: SessionLogStore;
  procRoot?: string;
  agentHomeFor?: (agent: string) => string | null;
  agentSecrets?: (agent: string, home: string) => Record<string, string>;
  triggerRunHarness?: RunHarnessFn;
  loginTickets?: LoginTicketStore;
  startAgents?: StartAgentOption[];
}): Elysia {
  // Prefer the process singletons unless the caller injects replacements (tests).
  const logs = opts?.logs ?? defaultDeps.logs;
  const acp =
    opts?.acp ??
    (opts?.logs ? createAcpBridge({ logs }) : defaultDeps.acp);
  setSessionLogStore(logs);
  setAcpBridge(acp);
  const deps: RuntimeDeps = {
    token: opts?.token ?? defaultDeps.token,
    store: opts?.store ?? defaultDeps.store,
    logs,
    acp,
    procRoot: opts?.procRoot,
    agentHomeFor: opts?.agentHomeFor,
    agentSecrets: opts?.agentSecrets,
    triggerRunHarness: opts?.triggerRunHarness,
    loginTickets: opts?.loginTickets ?? defaultDeps.loginTickets,
    startAgents: opts?.startAgents,
  };
  setActiveSessionStore(deps.store);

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
