import type { Backend, SessionRecord, SessionSpec } from "./types.ts";
import { applySandboxPolicy } from "../sandbox.ts";

/** Debug backend: records sessions without MicroVM (no RAM suspend). */
export function createNixBackend(workspaceRoot = process.cwd()): Backend {
  return {
    id: "nix",
    async create(spec: SessionSpec): Promise<SessionRecord> {
      const sandbox = applySandboxPolicy(workspaceRoot, "nix");
      return {
        ...spec,
        status: "running",
        createdAt: new Date().toISOString(),
        attachUrl: `/v1/sessions/${spec.id}/attach`,
        acpUrl: `/v1/sessions/${spec.id}/acp`,
        sandbox,
      };
    },
    async suspend(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "running" && session.status !== "idle") {
        throw new Error(`cannot suspend session in status ${session.status}`);
      }
      // No RAM snapshot — park as idle.
      return { ...session, status: "idle" };
    },
    async resume(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "idle" && session.status !== "suspended") {
        throw new Error(`cannot resume session in status ${session.status}`);
      }
      return { ...session, status: "running" };
    },
    async stop(session: SessionRecord): Promise<SessionRecord> {
      return { ...session, status: "stopped" };
    },
  };
}
