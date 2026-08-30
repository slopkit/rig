/** Pluggable execution backends for the runtime supervisor. */

export type SessionSpec = {
  id: string;
  name?: string;
  agent: string;
  backend: "firecracker" | "nix";
  work?: { prompt?: string; event?: unknown };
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
  attachUrl?: string;
  acpUrl?: string;
  webUrl?: string;
  error?: string;
  /** Applied sandbox policy summary (default-deny + grants). */
  sandbox?: {
    mode: "default-deny";
    backend: "nix" | "firecracker";
    policyPath: string | null;
    policy: unknown;
    gaps: string[];
  };
};

export interface Backend {
  readonly id: "firecracker" | "nix";
  /** Create and start a session (may include initial work). */
  create(spec: SessionSpec): Promise<SessionRecord>;
  suspend?(session: SessionRecord): Promise<SessionRecord>;
  resume?(session: SessionRecord): Promise<SessionRecord>;
  stop?(session: SessionRecord): Promise<SessionRecord>;
}
