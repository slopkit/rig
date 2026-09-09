import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { existsSync } from "node:fs";
import { envFirst } from "./env.ts";

/** True when `dir` is the slopkit-rig checkout (layers + agents, or git + AGENTS.md). */
export function isKitRoot(dir: string): boolean {
  return (
    (existsSync(join(dir, "layers")) && existsSync(join(dir, "agents"))) ||
    (existsSync(join(dir, ".git")) && existsSync(join(dir, "AGENTS.md")))
  );
}

/** Commands that eval the local flake (build, inspect, catalog lists). */
export function requireKitRoot(root: string, command: string): void {
  if (isKitRoot(root)) return;
  throw new Error(
    `${command} needs a kit workspace (agents/ + layers/, or RIG_ROOT). Pulled images: rig agent list / rig layer list`,
  );
}

/**
 * Resolve the monorepo root from a start directory (usually `import.meta.url`).
 * Compiled binaries live outside the checkout; their virtual paths walk up to
 * `/`, so we fall back to cwd instead of treating `/` as the kit root.
 */
export function resolveRootFrom(startDir: string): string {
  const fromEnv = envFirst("RIG_ROOT", "KIT_ROOT", "AGENTFILE_ROOT");
  if (fromEnv) return fromEnv;

  let dir = startDir;
  for (let i = 0; i < 8; i++) {
    if (isKitRoot(dir)) return dir;
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  const cwd = process.cwd();
  if (isKitRoot(cwd)) return cwd;
  return cwd;
}

/** Resolve monorepo root (directory containing layers/ + agents/). */
export function resolveRoot(): string {
  return resolveRootFrom(dirname(fileURLToPath(import.meta.url)));
}
