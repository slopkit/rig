import type { Backend, SessionRecord, SessionSpec } from "./types.ts";

/**
 * Firecracker backend — API + status machine stub.
 * Real VMM (jailer, snapshot, balloon) is not wired yet; sessions are recorded
 * so suspend/resume contracts can be exercised. Set KIT_FIRECRACKER_STUB=0 to
 * refuse create.
 */
export function createFirecrackerBackend(): Backend {
  const allowStub = process.env.KIT_FIRECRACKER_STUB !== "0";
  return {
    id: "firecracker",
    async create(spec: SessionSpec): Promise<SessionRecord> {
      if (!allowStub) {
        throw new Error(
          "firecracker backend refused (KIT_FIRECRACKER_STUB=0) — use backend=nix or wire VMM",
        );
      }
      return {
        ...spec,
        status: "running",
        createdAt: new Date().toISOString(),
        attachUrl: `/v1/sessions/${spec.id}/attach`,
        acpUrl: `/v1/sessions/${spec.id}/acp`,
        error: "firecracker VMM stub — no microVM started",
      };
    },
    async suspend(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "running" && session.status !== "idle") {
        throw new Error(`cannot suspend session in status ${session.status}`);
      }
      return {
        ...session,
        status: "suspended",
        error: session.error ?? "firecracker VMM stub — status-only suspend",
      };
    },
    async resume(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "suspended") {
        throw new Error(`cannot resume session in status ${session.status}`);
      }
      return {
        ...session,
        status: "running",
      };
    },
  };
}
