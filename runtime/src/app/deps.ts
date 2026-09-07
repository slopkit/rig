/**
 * Shared runtime dependencies injected into routes/handlers.
 */
import type { SessionStore } from "../sessions.ts";
import type { AcpBridge } from "../acp.ts";
import type { SessionLogStore } from "../session-logs.ts";

export type RuntimeDeps = {
  token: string;
  store: SessionStore;
  acp: AcpBridge;
  logs: SessionLogStore;
  /** `/proc` overlay for session RSS; tests pass a fixture tree. */
  procRoot?: string;
};
