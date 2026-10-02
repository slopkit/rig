/** Pluggable execution backends for the runtime. */

import type { TransferState } from "../../../rig/src/lib/transfer.ts";
import type { WorkdirSpec } from "../session-fs.ts";

export type { WorkdirSpec };

export type SessionSpec = {
  id: string;
  name?: string;
  agent: string;
  backend: "firecracker" | "nix";
  work?: { prompt?: string; event?: unknown };
  workdir?: WorkdirSpec;
  env?: Record<string, string>;
};

export type SessionStatus =
  | "creating"
  | "running"
  | "idle"
  | "suspended"
  | "stopped"
  | "failed";

export type SessionRecord = SessionSpec & {
  status: SessionStatus;
  createdAt: string;
  /** Set while status is `creating` (pull / unpack / start). */
  progress?: string;
  transfer?: TransferState;
  attachUrl?: string;
  acpUrl?: string;
  webUrl?: string;
  /** Public avatar from `agent.avatar` / the pulled card. */
  avatarUrl?: string;
  error?: string;
  /** Applied sandbox policy summary (default-deny + grants). */
  sandbox?: {
    mode: "default-deny";
    backend: "nix" | "firecracker";
    policyPath: string | null;
    policy: unknown;
    gaps: string[];
  };
  fs?: {
    homeDir: string;
    workdirHostPath: string;
    rootStorePath: string;
  };
};

export type CreateHooks = {
  persistFs?: (fs: NonNullable<SessionRecord["fs"]>) => void;
  beforeWork?: (record: SessionRecord) => void;
};

export interface Backend {
  readonly id: "firecracker" | "nix";
  /** Create and start a session (may include initial work). */
  create(spec: SessionSpec, hooks?: CreateHooks): Promise<SessionRecord>;
  suspend?(session: SessionRecord): Promise<SessionRecord>;
  resume?(session: SessionRecord): Promise<SessionRecord>;
  stop?(session: SessionRecord): Promise<SessionRecord>;
}
