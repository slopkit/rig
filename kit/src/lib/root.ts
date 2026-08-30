import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { existsSync } from "node:fs";

/** Resolve monorepo root (directory containing layers/ + agents/). */
export function resolveRoot(): string {
  if (process.env.KIT_ROOT || process.env.AGENTFILE_ROOT) {
    return process.env.KIT_ROOT || process.env.AGENTFILE_ROOT!;
  }

  let dir = dirname(fileURLToPath(import.meta.url));
  for (let i = 0; i < 8; i++) {
    if (existsSync(join(dir, "layers")) && existsSync(join(dir, "agents"))) {
      return dir;
    }
    if (existsSync(join(dir, ".git")) && existsSync(join(dir, "AGENTS.md"))) {
      return dir;
    }
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  // Fallback: kit/src/lib → ../../..
  return join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
}
