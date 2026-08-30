/**
 * Sandbox policy application for the nix backend (best-effort).
 *
 * Spec: default-deny; enforcement is backend-specific. Without Firecracker
 * guest controls, we load `.agent/sandbox.enforce.json` (or sandbox.json)
 * and attach it to the session so clients/auditors see the active policy.
 * Host net/fs lockdown is not claimed here — gaps are documented on the record.
 */
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

export type AppliedSandbox = {
  mode: "default-deny";
  backend: "nix" | "firecracker";
  policyPath: string | null;
  policy: unknown;
  gaps: string[];
};

export function applySandboxPolicy(
  workspaceRoot: string,
  backend: "nix" | "firecracker" = "nix",
): AppliedSandbox {
  const enforcePath = join(workspaceRoot, ".agent", "sandbox.enforce.json");
  const sandboxPath = join(workspaceRoot, ".agent", "sandbox.json");
  let policy: unknown = {
    networkAllow: [],
    fsWriteAllow: [],
  };
  let policyPath: string | null = null;

  if (existsSync(enforcePath)) {
    policyPath = enforcePath;
    try {
      const raw = JSON.parse(readFileSync(enforcePath, "utf8")) as {
        policy?: unknown;
        mode?: string;
      };
      policy = raw.policy ?? raw;
    } catch (e) {
      return {
        mode: "default-deny",
        backend,
        policyPath,
        policy: { error: `invalid sandbox.enforce.json: ${String(e)}` },
        gaps: ["sandbox policy file unreadable — default deny assumed"],
      };
    }
  } else if (existsSync(sandboxPath)) {
    policyPath = sandboxPath;
    try {
      policy = JSON.parse(readFileSync(sandboxPath, "utf8"));
    } catch (e) {
      return {
        mode: "default-deny",
        backend,
        policyPath,
        policy: { error: `invalid sandbox.json: ${String(e)}` },
        gaps: ["sandbox policy file unreadable — default deny assumed"],
      };
    }
  }

  const gaps =
    backend === "nix"
      ? [
          "nix backend: no host network namespace isolation in v1",
          "nix backend: writeAllow is advisory — not landlock/enforced",
        ]
      : [
          "firecracker: guest LSM/landlock + net filter apply when VMM is wired",
        ];

  return {
    mode: "default-deny",
    backend,
    policyPath,
    policy,
    gaps,
  };
}
