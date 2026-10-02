import type { S3Client } from "bun";
import type { ArtifactCard, RepoCatalog } from "./card.ts";
import { objectPrefix, parseImageRef } from "./image-ref.ts";
import { loadCatalog, writeRepoHome } from "./publish.ts";
import { s3Delete, s3ReadText } from "./s3-repo.ts";

export type RepoRemoveTarget = {
  repo: string;
  kind: "agent" | "layer";
  name: string;
};

const HOST = /^[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+\//;

/**
 * Resolve `rig repo remove <target>` into a repo + kind + name.
 * Accepts a full/short image ref (`host/layers/name@tag`), a kind path
 * (`layers/name`), or a bare name that is looked up in the catalog.
 */
export function resolveRepoRemoveTarget(
  raw: string,
  defaultRepo: string,
  catalog: RepoCatalog,
): RepoRemoveTarget {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error("empty name");

  const kindPath = trimmed.match(/^(layers|agents)\/([^/@]+)(?:@[^/]*)?$/);
  if (kindPath) {
    return {
      repo: defaultRepo,
      kind: kindPath[1] === "layers" ? "layer" : "agent",
      name: kindPath[2]!,
    };
  }

  if (trimmed.startsWith("s3://") || /^https?:\/\//i.test(trimmed) || HOST.test(trimmed)) {
    const ref = parseImageRef(trimmed, defaultRepo);
    return { repo: ref.repo, kind: ref.kind, name: ref.name };
  }

  const name = trimmed.replace(/@[^@]*$/, "");
  const inLayers = catalog.layers.some((entry) => entry.name === name);
  const inAgents = catalog.agents.some((entry) => entry.name === name);
  if (inLayers && inAgents) {
    throw new Error(
      `'${name}' is both a layer and an agent; use layers/${name} or agents/${name}`,
    );
  }
  if (inLayers) return { repo: defaultRepo, kind: "layer", name };
  if (inAgents) return { repo: defaultRepo, kind: "agent", name };
  throw new Error(`'${name}' not found in ${defaultRepo}; use layers/${name} or agents/${name}`);
}

export type RemoveRepoResult = {
  repo: string;
  kind: "agent" | "layer";
  name: string;
  deleted: string[];
  catalogEntryRemoved: boolean;
  dryRun: boolean;
};

/**
 * Delete a published artifact's card objects, flake archive, and catalog entry
 * from a registry. NAR cache objects are left in place (shared across images).
 */
export async function removeRepoArtifact(opts: {
  root: string;
  client: S3Client;
  repo: string;
  kind: "agent" | "layer";
  name: string;
  dryRun?: boolean;
  catalog?: RepoCatalog;
  log?: (message: string) => void;
}): Promise<RemoveRepoResult> {
  const log = opts.log ?? (() => {});
  const catalog = opts.catalog ?? (await loadCatalog(opts.client, opts.repo));
  const list = opts.kind === "agent" ? catalog.agents : catalog.layers;
  const entry = list.find((candidate) => candidate.name === opts.name);

  const tags = new Set<string>(["latest"]);
  if (entry) {
    tags.add(entry.latest);
    for (const version of entry.versions) tags.add(version.tag);
  }

  const keys = new Set<string>();
  for (const tag of tags) {
    const prefix = objectPrefix({
      repo: opts.repo,
      kind: opts.kind,
      name: opts.name,
      tag,
    });
    keys.add(prefix);
    keys.add(`${prefix}/card.json`);
    keys.add(`${prefix}/avatar.png`);
    keys.add(`${prefix}/avatar.svg`);
    const raw = await s3ReadText(opts.client, `${prefix}/card.json`);
    if (raw) {
      try {
        const card = JSON.parse(raw) as ArtifactCard;
        const avatar = card.avatarUrl?.split("/").pop();
        if (avatar) keys.add(`${prefix}/${avatar}`);
        const flake = card.flake?.url?.split("/").pop();
        if (flake) keys.add(`${prefix}/${flake}`);
      } catch {
        /* malformed card — delete the standard keys anyway */
      }
    }
  }

  const deleted: string[] = [];
  for (const key of keys) {
    if (opts.dryRun) {
      log(`would delete ${key}`);
      continue;
    }
    await s3Delete(opts.client, key);
    log(`deleted ${key}`);
    deleted.push(key);
  }

  let catalogEntryRemoved = false;
  if (entry) {
    catalogEntryRemoved = true;
    if (!opts.dryRun) {
      const idx = list.findIndex((candidate) => candidate.name === opts.name);
      if (idx !== -1) list.splice(idx, 1);
      catalog.updatedAt = new Date().toISOString();
      await writeRepoHome(opts.client, opts.root, catalog);
    }
  }

  return {
    repo: opts.repo,
    kind: opts.kind,
    name: opts.name,
    deleted,
    catalogEntryRemoved,
    dryRun: Boolean(opts.dryRun),
  };
}
