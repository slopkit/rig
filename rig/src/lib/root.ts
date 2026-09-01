import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { existsSync } from "node:fs";
import { envFirst } from "./env.ts";

/** Resolve monorepo root (directory containing layers/ + agents/). */
export function resolveRoot(): string {
  const fromEnv = envFirst("RIG_ROOT", "KIT_ROOT", "AGENTFILE_ROOT");
  if (fromEnv) return fromEnv;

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
  // Fallback: rig/src/lib → ../../..
  return join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
}
