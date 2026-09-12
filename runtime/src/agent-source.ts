import { existsSync } from "node:fs";
import { join } from "node:path";
import { isSessionImageRef } from "../../rig/src/lib/image-ref.ts";

export type SessionAgentSource =
  | { kind: "image"; ref: string }
  | { kind: "catalog"; name: string };

/**
 * Decide whether session create should pull a registry image or nix-build
 * from the workspace catalog.
 *
 * Image refs always pull. A flake + `.git` tree is an authoring checkout
 * (local `rig session create` from this repo). The runtime container copies
 * `flake.nix` but not `.git`, so a bare name there is `name@latest`.
 */
export function sessionAgentSource(
  agent: string,
  workspaceRoot: string,
): SessionAgentSource {
  const trimmed = agent.trim();
  if (isSessionImageRef(trimmed)) {
    return { kind: "image", ref: trimmed };
  }
  const authoring =
    existsSync(join(workspaceRoot, "flake.nix")) &&
    existsSync(join(workspaceRoot, ".git"));
  if (authoring) {
    return { kind: "catalog", name: trimmed };
  }
  return { kind: "image", ref: `${trimmed}@latest` };
}
