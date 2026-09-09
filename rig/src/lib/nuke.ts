/**
 * Wipe local Rig state so install + first pull can be retested.
 * Hidden: `rig nuke --confirm`. Does not delete a system /nix.
 */
import { existsSync, rmSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

function homeDir(env: NodeJS.ProcessEnv): string {
  if (env.HOME && env.HOME.length > 0) return env.HOME;
  return homedir();
}

function dataDir(env: NodeJS.ProcessEnv): string {
  const override = env.RIG_DATA_DIR || env.KIT_DATA_DIR;
  if (override) return override;
  const xdg = env.XDG_DATA_HOME;
  if (xdg) return join(xdg, "rig");
  return join(homeDir(env), ".local", "share", "rig");
}

function configDir(env: NodeJS.ProcessEnv): string {
  const override = env.RIG_CONFIG_DIR || env.KIT_CONFIG_DIR;
  if (override) return override;
  const xdg = env.XDG_CONFIG_HOME;
  const base = xdg && xdg.length > 0 ? xdg : join(homeDir(env), ".config");
  return join(base, "rig");
}

function cacheDir(env: NodeJS.ProcessEnv): string {
  const xdg = env.XDG_CACHE_HOME;
  const base = xdg && xdg.length > 0 ? xdg : join(homeDir(env), ".cache");
  return join(base, "rig");
}

function rigBin(env: NodeJS.ProcessEnv): string {
  if (env.RIG_BIN && env.RIG_BIN.length > 0) return env.RIG_BIN;
  return join(homeDir(env), ".local", "bin", "rig");
}

function nixBin(env: NodeJS.ProcessEnv): string {
  if (env.RIG_NIX_BIN && env.RIG_NIX_BIN.length > 0) return env.RIG_NIX_BIN;
  return join(homeDir(env), ".local", "bin", "nix");
}

function nixPortableHome(env: NodeJS.ProcessEnv): string {
  if (env.NP_LOCATION && env.NP_LOCATION.length > 0) return env.NP_LOCATION;
  return join(homeDir(env), ".nix-portable");
}

/** Refuse host Nix and other system trees. */
export function isNukeSafePath(path: string): boolean {
  if (!path || path === "/") return false;
  if (path === "/nix" || path.startsWith("/nix/")) return false;
  if (path === "/usr" || path.startsWith("/usr/")) return false;
  if (path === "/etc" || path.startsWith("/etc/")) return false;
  return true;
}

export function collectNukePaths(env: NodeJS.ProcessEnv = process.env): string[] {
  const nix = nixBin(env);
  const raw = [
    dataDir(env),
    configDir(env),
    cacheDir(env),
    rigBin(env),
    nix,
    join(dirname(nix), "nix-store"),
    join(dirname(nix), "nix-build"),
    join(dirname(nix), "nix-instantiate"),
    env.RIG_NIX_HOME,
    env.RIG_NIX_CACHE_DIR,
    env.RIG_CACHE_DIR || env.KIT_CACHE_DIR,
    nixPortableHome(env),
  ].filter((p): p is string => typeof p === "string" && p.length > 0);

  const seen = new Set<string>();
  const out: string[] = [];
  for (const path of raw) {
    if (!isNukeSafePath(path) || seen.has(path)) continue;
    seen.add(path);
    out.push(path);
  }
  return out;
}

export function nukeLocal(opts: {
  confirm: boolean;
  paths: string[];
  remove?: (path: string) => void;
  exists?: (path: string) => boolean;
}): string[] {
  if (!opts.confirm) {
    throw new Error("rig nuke requires --confirm");
  }
  const exists = opts.exists ?? ((p) => existsSync(p));
  const remove =
    opts.remove ?? ((p) => rmSync(p, { recursive: true, force: true }));
  const removed: string[] = [];
  for (const path of opts.paths) {
    if (!isNukeSafePath(path) || !exists(path)) continue;
    remove(path);
    removed.push(path);
  }
  return removed;
}
