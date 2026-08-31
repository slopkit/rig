import type {
  Backend,
  SessionRecord,
  SessionSpec,
} from "../src/backends/types.ts";

/** Lightweight backend for tests that exercise the store or handlers, not Nix. */
export function createTestNixBackend(): Backend {
  return {
    id: "nix",
    async create(spec: SessionSpec): Promise<SessionRecord> {
      return {
        ...spec,
        status: "running",
        createdAt: new Date().toISOString(),
        attachUrl: `/v1/sessions/${spec.id}/attach`,
        acpUrl: `/v1/sessions/${spec.id}/acp`,
      };
    },
    async suspend(session: SessionRecord): Promise<SessionRecord> {
      return { ...session, status: "idle" };
    },
    async resume(session: SessionRecord): Promise<SessionRecord> {
      return { ...session, status: "running" };
    },
    async stop(session: SessionRecord): Promise<SessionRecord> {
      return { ...session, status: "stopped" };
    },
  };
}
