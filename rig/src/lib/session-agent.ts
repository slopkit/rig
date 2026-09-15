/**
 * Resolve `rig session create --agent` against an image ref, a pulled
 * image in `$RIG_DATA_DIR`, or the local flake catalog.
 */
import { existsSync } from "node:fs";
import { join } from "node:path";
import { isSessionImageRef } from "./image-ref.ts";
import { findLocalAgent, openRigDb } from "./local-images.ts";
import { evalCatalog } from "./nix-eval.ts";
import { resolveAgentName } from "./resolve-agent.ts";

export type ResolvedSessionAgent = {
  source: "image" | "catalog" | "pulled";
  /** Value posted as `agent` (image URL or catalog name). */
  agent: string;
  /** Original `--agent` token, used for default session names. */
  image: string;
};

export type ResolveSessionAgentOpts = {
  root: string;
  dataDir: string;
  evalCatalog?: (root: string) => Promise<{
    agents: Record<string, { name: string; compose?: string[] }>;
  }>;
  flakeExists?: (root: string) => boolean;
};

function hasFlake(root: string, check?: (root: string) => boolean): boolean {
  if (check) return check(root);
  return existsSync(join(root, "flake.nix"));
}

function tryPulledAgent(dataDir: string, raw: string) {
  const db = openRigDb(dataDir);
  try {
    return findLocalAgent(db, raw);
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (/ambiguous/.test(msg)) throw e;
    return null;
  } finally {
    db.close();
  }
}

export async function resolveSessionAgent(
  raw: string,
  opts: ResolveSessionAgentOpts,
): Promise<ResolvedSessionAgent> {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error("agent name is empty");
  if (isSessionImageRef(trimmed)) {
    return { source: "image", agent: trimmed, image: trimmed };
  }

  const pulled = tryPulledAgent(opts.dataDir, trimmed);

  if (hasFlake(opts.root, opts.flakeExists)) {
    try {
      const catalog = await (opts.evalCatalog ?? evalCatalog)(opts.root);
      const resolved = resolveAgentName(
        trimmed,
        Object.values(catalog.agents).map((a) => ({
          name: a.name,
          compose: a.compose ?? [],
        })),
      );
      return { source: "catalog", agent: resolved.name, image: trimmed };
    } catch (e) {
      if (pulled) {
        return { source: "pulled", agent: pulled.image, image: trimmed };
      }
      throw e;
    }
  }

  if (pulled) {
    return { source: "pulled", agent: pulled.image, image: trimmed };
  }
  throw new Error(`pulled agent not found: ${trimmed}`);
}
