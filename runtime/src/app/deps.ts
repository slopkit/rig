/**
 * Shared runtime dependencies injected into routes/handlers.
 */
import type { SessionStore } from "../sessions.ts";
import type { AcpBridge } from "../acp.ts";
import type { SessionLogStore } from "../session-logs.ts";
import type { RunHarnessFn } from "../acp.ts";

export type RuntimeDeps = {
  token: string;
  store: SessionStore;
  acp: AcpBridge;
  logs: SessionLogStore;
  /** `/proc` overlay for session RSS; tests pass a fixture tree. */
  procRoot?: string;
  /**
   * Resolve a pulled agent's materialized home directory, or null if the agent
   * is not pulled locally. Production looks up pulled images via `local-images`;
   * tests inject a temp dir.
   */
  agentHomeFor?: (agent: string) => string | null;
  /**
   * Resolve a secretspec env value for an agent. Production uses the
   * secretspec SDK; tests inject a stub.
   */
  secretsFor?: (agent: string, env: string) => string | undefined;
  /**
   * Override the harness runner used by trigger prompt delivery. Production
   * leaves this unset (the default `runSessionHarness` is used); tests inject
   * a stub so they do not need a real bwrap/harness.json fixture.
   */
  triggerRunHarness?: RunHarnessFn;
};
