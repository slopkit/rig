/**
 * Shared runtime dependencies injected into routes/handlers.
 */
import type { SessionStore } from "../sessions.ts";
import type { AcpBridge } from "../acp.ts";
import type { SessionLogStore } from "../session-logs.ts";
import type { RunHarnessFn } from "../acp.ts";
import type { LoginTicketStore } from "../web/login-tickets.ts";
import type { StartAgentOption } from "../web/start-agents.ts";

export type RuntimeDeps = {
  token: string;
  store: SessionStore;
  acp: AcpBridge;
  logs: SessionLogStore;
  loginTickets: LoginTicketStore;
  /** `/proc` overlay for session RSS; tests pass a fixture tree. */
  procRoot?: string;
  /**
   * Resolve a pulled agent's materialized home directory, or null if the agent
   * is not pulled locally. Production looks up pulled images via `local-images`;
   * tests inject a temp dir.
   */
  agentHomeFor?: (agent: string) => string | null;
  /**
   * Resolve every secretspec value for an agent, given its materialized home.
   * Production uses the secretspec SDK (`triggers/secrets.ts`); tests inject a
   * stub. One call per webhook covers both provider auth and handler env.
   */
  agentSecrets?: (agent: string, home: string) => Record<string, string>;
  /**
   * Override the harness runner used by trigger prompt delivery. Production
   * leaves this unset (the default `runSessionHarness` is used); tests inject
   * a stub so they do not need a real bwrap/harness.json fixture.
   */
  triggerRunHarness?: RunHarnessFn;
  /** Latest pulled agents for the start-session picker. Tests inject a fixture. */
  startAgents?: StartAgentOption[];
};
