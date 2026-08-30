/**
 * Shared runtime dependencies injected into routes/handlers.
 */
import type { SessionStore } from "../sessions.ts";
import type { AcpBridge } from "../acp.ts";

export type RuntimeDeps = {
  token: string;
  store: SessionStore;
  acp: AcpBridge;
};
