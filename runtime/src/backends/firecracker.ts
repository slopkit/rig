import type { Backend, SessionRecord, SessionSpec } from "./types.ts";

/** Firecracker backend — interface present; full VMM wiring is a later slice. */
export function createFirecrackerBackend(): Backend {
  return {
    id: "firecracker",
    async create(_spec: SessionSpec): Promise<SessionRecord> {
      throw new Error(
        "firecracker backend not implemented in this slice — use backend=nix or implement VMM orchestration",
      );
    },
    async suspend(session: SessionRecord): Promise<SessionRecord> {
      return { ...session, status: "suspended" };
    },
    async resume(session: SessionRecord): Promise<SessionRecord> {
      return { ...session, status: "running" };
    },
  };
}
