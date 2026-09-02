import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { ArtifactCard } from "./card.ts";
import { defaultNarCacheDir, dedupeByNarHash, hasNar, putNar } from "./nar-cache.ts";
import {
  formatImageRef,
  objectPrefix,
  parseImageRef,
  publicObjectUrl,
  type ImageKind,
  type ImageRef,
} from "./image-ref.ts";
import { fetchPublicBytes, fetchPublicText, narObjectKey } from "./s3-repo.ts";
import type { KitConfig } from "./registry.ts";
import { formatPushBytes } from "./publish.ts";

export type PullResult = {
  image: string;
  card: ArtifactCard;
  narPath: string;
  materializeNarPath?: string;
  fetched: string[];
  reused: string[];
};

export function resolveImageName(raw: string, cfg: KitConfig, kind?: ImageKind): ImageRef[] {
  try {
    return [parseImageRef(raw, undefined, kind ?? "layer")];
  } catch {
    // bare name@tag — try configured repositories
  }
  const at = raw.lastIndexOf("@");
  const name = at > 0 ? raw.slice(0, at) : raw;
  const tag = at > 0 ? raw.slice(at + 1) || "latest" : "latest";
  const kinds: ImageKind[] = kind ? [kind] : ["agent", "layer"];
  const candidates: ImageRef[] = [];
  for (const repo of cfg.repositories) {
    for (const k of kinds) {
      candidates.push({ repo, kind: k, name, tag });
    }
  }
  if (candidates.length === 0) {
    throw new Error(
      `image '${raw}' has no repository URL and $XDG_CONFIG_HOME/rig/config.toml repositories is empty`,
    );
  }
  return candidates;
}

async function fetchCard(ref: ImageRef): Promise<ArtifactCard | null> {
  const url = publicObjectUrl(ref.repo, `${objectPrefix(ref)}/card.json`);
  const text = await fetchPublicText(url);
  if (!text) return null;
  return JSON.parse(text) as ArtifactCard;
}


export type PullLogger = (message: string) => void;

async function ensureNar(
  repo: string,
  narHash: string,
  cacheDir: string,
  fetched: string[],
  reused: string[],
  log: PullLogger,
): Promise<string> {
  const { narCachePath } = await import("./nar-cache.ts");
  if (hasNar(cacheDir, narHash)) {
    reused.push(narHash);
    log(`reusing NAR ${narHash.slice(0, 24)}…`);
    return narCachePath(cacheDir, narHash);
  }
  const url = publicObjectUrl(repo, narObjectKey(repo, narHash));
  log(`downloading ${url}`);
  const bytes = await fetchPublicBytes(url);
  if (!bytes) throw new Error(`NAR not found at ${url}`);
  log(`downloaded ${formatPushBytes(bytes.byteLength)}`);
  putNar(cacheDir, bytes, narHash);
  fetched.push(narHash);
  return narCachePath(cacheDir, narHash);
}

export async function pullImage(
  raw: string,
  cfg: KitConfig,
  opts: { cacheDir?: string; kind?: ImageKind; onProgress?: PullLogger } = {},
): Promise<PullResult> {
  const cacheDir = opts.cacheDir ?? defaultNarCacheDir();
  const log = opts.onProgress ?? (() => {});
  const candidates = resolveImageName(raw, cfg, opts.kind);
  log(`resolving ${raw}`);
  let card: ArtifactCard | null = null;
  let ref: ImageRef | null = null;
  const errors: string[] = [];
  for (const candidate of candidates) {
    try {
      card = await fetchCard(candidate);
      if (card) {
        ref = candidate;
        break;
      }
    } catch (e) {
      errors.push(`${formatImageRef(candidate)}: ${e instanceof Error ? e.message : String(e)}`);
    }
  }
  if (!card || !ref) {
    throw new Error(
      `could not pull '${raw}' from ${candidates.length} candidate(s)${errors.length ? `: ${errors[0]}` : ""}`,
    );
  }
  if (!card.narHash) throw new Error(`card for ${formatImageRef(ref)} has no narHash`);

  const fetched: string[] = [];
  const reused: string[] = [];
  const narPath = await ensureNar(ref.repo, card.narHash, cacheDir, fetched, reused, log);

  const layers = dedupeByNarHash(card.layers.filter((l) => l.narHash));
  for (const layer of layers) {
    const layerRepo = parseImageRef(layer.image).repo;
    await ensureNar(layerRepo, layer.narHash, cacheDir, fetched, reused, log);
  }

  mkdirSync(cacheDir, { recursive: true });
  writeFileSync(join(cacheDir, `${card.kind}-${card.name}-${card.tag}.card.json`), JSON.stringify(card, null, 2));

  let materializeNarPath: string | undefined;
  if (card.materializeNarHash) {
    materializeNarPath = await ensureNar(
      ref.repo,
      card.materializeNarHash,
      cacheDir,
      fetched,
      reused,
      log,
    );
  }

  return {
    image: formatImageRef(ref),
    card,
    narPath,
    materializeNarPath,
    fetched,
    reused,
  };
}
