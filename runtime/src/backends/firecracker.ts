/**
 * Firecracker backend — API + status machine.
 * Real VMM requires /dev/kvm. Without it, create still records a stub session
 * (unless KIT_FIRECRACKER_STUB=0) so suspend/resume contracts can be tested.
 * Stub sessions are `idle` (not `running`) — no guest is executing.
 */
import { existsSync } from "node:fs";
import type { Backend, CreateHooks, SessionRecord, SessionSpec } from "./types.ts";
import { applySandboxPolicy } from "../sandbox.ts";

function kvmAvailable(): boolean {
  return existsSync("/dev/kvm");
}

export function createFirecrackerBackend(workspaceRoot = process.cwd()): Backend {
  const allowStub = process.env.KIT_FIRECRACKER_STUB !== "0";
  return {
    id: "firecracker",
    async create(spec: SessionSpec, _hooks?: CreateHooks): Promise<SessionRecord> {
      const kvm = kvmAvailable();
      if (!kvm && !allowStub) {
        throw new Error(
          "firecracker backend refused: no /dev/kvm and KIT_FIRECRACKER_STUB=0",
        );
      }
      const sandbox = applySandboxPolicy(workspaceRoot, "firecracker");
      const status = kvm ? "running" : "idle";
      return {
        ...spec,
        status,
        createdAt: new Date().toISOString(),
        attachUrl: `/v1/sessions/${spec.id}/attach`,
        acpUrl: `/v1/sessions/${spec.id}/acp`,
        sandbox,
        error: kvm
          ? "firecracker VMM not fully wired — session recorded on KVM host"
          : "firecracker VMM stub — no /dev/kvm; status-only session (idle)",
      };
    },
    async suspend(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "running" && session.status !== "idle") {
        throw new Error(`cannot suspend session in status ${session.status}`);
      }
      return {
        ...session,
        status: "suspended",
        error:
          session.error ??
          (kvmAvailable()
            ? "firecracker suspend stub — snapshot API not wired"
            : "firecracker VMM stub — status-only suspend"),
      };
    },
    async resume(session: SessionRecord): Promise<SessionRecord> {
      if (session.status !== "suspended") {
        throw new Error(`cannot resume session in status ${session.status}`);
      }
      return {
        ...session,
        status: kvmAvailable() ? "running" : "idle",
      };
    },
  };
}
