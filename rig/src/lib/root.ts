import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { existsSync, readFileSync } from "node:fs";
import { envFirst } from "./env.ts";

/** True when `dir` is an empty or populated workspace flake. */
export function isWorkspaceRoot(dir: string): boolean {
  const flake = join(dir, "flake.nix");
  if (!existsSync(flake)) return false;
  const source = readFileSync(flake, "utf8");
  let code = "";
  let quote: '"' | "''" | undefined;
  for (let i = 0; i < source.length; i++) {
    if (quote === "''") {
      if (source.startsWith("''", i)) {
        quote = undefined;
        i++;
      }
      continue;
    }
    if (quote === '"') {
      if (source[i] === "\\") i++;
      else if (source[i] === '"') quote = undefined;
      continue;
    }
    if (source[i] === "#") {
      while (i < source.length && source[i] !== "\n") i++;
      continue;
    }
    if (source.startsWith("''", i)) {
      quote = "''";
      i++;
      continue;
    }
    if (source[i] === '"') {
      quote = '"';
      continue;
    }
    code += source[i];
  }
  return /rig\s*\.\s*lib\s*\.\s*workspace/.test(code);
}

/** True when `dir` is the slopkit-rig checkout or a workspace. */
export function isKitRoot(dir: string): boolean {
  return (
    isWorkspaceRoot(dir) ||
    (existsSync(join(dir, "layers")) && existsSync(join(dir, "agents"))) ||
    (existsSync(join(dir, ".git")) && existsSync(join(dir, "AGENTS.md")))
  );
}

/** Commands that require the local flake (build and catalog lists). */
export function requireKitRoot(root: string, command: string): void {
  if (isKitRoot(root)) return;
  throw new Error(
    `${command} needs a rig workspace (flake.nix calls rig.lib.workspace, or agents/ + layers/, or RIG_ROOT). Create one with \`rig new workspace\`. Pulled images: rig agent list / rig layer list`,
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

  const cwd = process.cwd();
  let dir = startDir;
  for (let i = 0; i < 8; i++) {
    if (isKitRoot(dir)) return dir;
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  if (isKitRoot(cwd)) return cwd;
  return cwd;
}

/** Resolve monorepo or workspace root. */
export function resolveRoot(): string {
  if (isKitRoot(process.cwd())) return process.cwd();
  return resolveRootFrom(dirname(fileURLToPath(import.meta.url)));
}
