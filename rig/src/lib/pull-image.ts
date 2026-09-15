import type { ArtifactCard } from "./card.ts";
import { cacheUrl } from "./nix-cache.ts";
import { applyHostClosure, hostNixSystem, type NixSystem } from "./nix-system.ts";
import {
  formatImageRef,
  isImageRepoRef,
  objectPrefix,
  parseImageRef,
  publicObjectUrl,
  type ImageKind,
  type ImageRef,
} from "./image-ref.ts";
import { fetchPublicText } from "./s3-repo.ts";
import type { KitConfig } from "./registry.ts";
import { resolveNix } from "./nix-bin.ts";
import { $ } from "bun";

export type PullResult = {
  image: string;
  card: ArtifactCard;
  storePath?: string;
  cacheUrl: string;
  materializeStorePath?: string;
  fetched: string[];
  reused: string[];
  /** Nix store path of the prefetched composition archive, when present. */
  flakePath?: string;
};

/** True when `rig pull` should treat `ref` as a published image, not a flake-ref. */
export function isImagePullRef(ref: string, cfg: KitConfig): boolean {
  if (ref.startsWith("-")) return false;
  return (
    /^s3:\/\//i.test(ref) ||
    /^https?:\/\//i.test(ref) ||
    /\/(agents|layers)\//.test(ref) ||
    isImageRepoRef(ref) ||
    (cfg.repositories.length > 0 && !ref.includes("/"))
  );
}

export function resolveImageName(raw: string, cfg: KitConfig, kind?: ImageKind): ImageRef[] {
  try {
    const parsed = parseImageRef(raw, undefined, kind ?? "agent");
    if (kind || /\/(agents|layers)\//.test(raw)) return [parsed];
    if (isImageRepoRef(raw)) {
      return [
        parseImageRef(raw, undefined, "agent"),
        parseImageRef(raw, undefined, "layer"),
      ];
    }
    return [parsed];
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

export async function prefetchLayerFlake(
  flake: NonNullable<ArtifactCard["flake"]>,
): Promise<string> {
  validateCardFlakeUrl(flake.url);
  const nix = await resolveNix();
  const result = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes flake prefetch --json ${flake.url}`
    .quiet().nothrow();
  if (result.exitCode !== 0) {
    throw new Error(
      `could not prefetch layer flake ${flake.url}: ${result.stderr.toString().trim() || result.stdout.toString().trim()}`,
    );
  }
  const output = JSON.parse(result.stdout.toString()) as { storePath?: string; hash?: string; narHash?: string };
  const storePath = output.storePath;
  if (!storePath) throw new Error(`could not prefetch layer flake ${flake.url}: no store path`);
  const actual = output.hash ?? output.narHash;
  if (!actual || actual !== flake.narHash) {
    throw new Error(
      `layer flake ${flake.url} does not match the card lock (${actual} != ${flake.narHash})`,
    );
  }
  return storePath;
}

export function validateCardFlakeUrl(raw: string): void {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new Error(`invalid layer flake archive URL '${raw}'`);
  }
  if (
    url.protocol !== "https:" ||
    !url.hostname ||
    !/^\/(?:[^/]+\/)?layers\/[A-Za-z0-9._-]+@[A-Za-z0-9._-]+\/flake\.tar\.gz$/.test(
      url.pathname,
    ) ||
    url.search ||
    url.hash
  ) {
    throw new Error(`invalid layer flake archive URL '${raw}'`);
  }
}

export type PullLogger = (message: string) => void;

export async function pullImage(
  raw: string,
  cfg: KitConfig,
  opts: {
    kind?: ImageKind;
    onProgress?: PullLogger;
    system?: NixSystem;
    prefetchFlake?: (flake: NonNullable<ArtifactCard["flake"]>) => Promise<string>;
  } = {},
): Promise<PullResult> {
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
  const host = opts.system ?? hostNixSystem();
  const selected = applyHostClosure(card, host);
  if (!selected.storePath && selected.kind !== "layer") {
    throw new Error(`card for ${formatImageRef(ref)} has no storePath — republish the image`);
  }
  const substituter = selected.cacheUrl || cacheUrl(ref.repo);
  if (selected.storePath) log(`cache ${substituter} storePath=${selected.storePath} system=${host}`);
  else log(`card-only ${formatImageRef(ref)} (no session root)`);
  const flakePath =
    selected.kind === "layer" && selected.flake
      ? await (opts.prefetchFlake ?? prefetchLayerFlake)(selected.flake)
      : undefined;
  return {
    image: formatImageRef(ref),
    card: selected,
    storePath: selected.storePath,
    cacheUrl: substituter,
    materializeStorePath: selected.materializeStorePath,
    fetched: [],
    reused: [],
    ...(flakePath ? { flakePath } : {}),
  };
}
