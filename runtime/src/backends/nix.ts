import type { Backend, SessionRecord, SessionSpec } from "./types.ts";

/** Debug backend: records sessions without MicroVM (no RAM suspend). */
export function createNixBackend(): Backend {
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
    async stop(session: SessionRecord): Promise<SessionRecord> {
      return { ...session, status: "stopped" };
    },
  };
}
