import { existsSync, readFileSync } from "node:fs";
import {
  bytesToMiB,
  fakePulls,
  type ArtifactCard,
  type CardLayerRef,
  type CardSecret,
  type CardVersion,
} from "./card.ts";
import { formatImageRef, publicObjectUrl, type ImageRef } from "./image-ref.ts";
import { avatarFile } from "./avatar.ts";
import { objectPrefix } from "./image-ref.ts";
import type { NixAgent, NixCatalog, NixLayer } from "./nix-eval.ts";

export function parseSecretspecSecrets(text: string): CardSecret[] {
  const out: CardSecret[] = [];
  for (const line of text.split("\n")) {
    const m = line.match(/^([A-Z][A-Z0-9_]*)\s*=\s*\{([^}]*)\}/);
    if (!m) continue;
    const fields = m[2];
    const desc = fields.match(/description\s*=\s*"([^"]*)"/);
    const req = !/required\s*=\s*false/.test(fields);
    out.push({ name: m[1], required: req, description: desc?.[1] });
  }
  return out;
}

export function layerSecrets(root: string, layer: NixLayer): CardSecret[] {
  if (!layer.secretspec || !existsSync(layer.secretspec)) return [];
  return parseSecretspecSecrets(readFileSync(layer.secretspec, "utf8"));
}

export function buildLayerCard(opts: {
  root: string;
  repo: string;
  layer: NixLayer;
  tag: string;
  narHash: string;
  sizeBytes: number;
  versions: CardVersion[];
}): ArtifactCard {
  const ref: ImageRef = { repo: opts.repo, kind: "layer", name: opts.layer.name, tag: opts.tag };
  const image = formatImageRef(ref);
  const prefix = objectPrefix(ref);
  const avatar = avatarFile(opts.root, opts.layer.name);
  return {
    kind: "layer",
    name: opts.layer.name,
    tag: opts.tag,
    description: opts.layer.description,
    repo: opts.repo,
    image,
    avatarUrl: publicObjectUrl(opts.repo, `${prefix}/${avatar.file}`),
    stack: [],
    depends: opts.layer.depends,
    layers: opts.layer.depends.map((name) => layerRef(opts.repo, name, opts.tag, "")),
    secrets: layerSecrets(opts.root, opts.layer),
    skills: opts.layer.skills.map((s) => s.name),
    mcp: Object.keys(opts.layer.mcp),
    sandbox: {
      networkAllow: opts.layer.sandbox.networkAllow.length,
      writeAllow: opts.layer.sandbox.fsWriteAllow.length,
    },
    narHash: opts.narHash,
    sizeBytes: opts.sizeBytes,
    sizeMiB: bytesToMiB(opts.sizeBytes),
    pulls: fakePulls(opts.layer.name, opts.tag),
    versions: opts.versions,
    publishedAt: new Date().toISOString(),
    pullCommand: `kit pull ${image}`,
  };
}

export function buildAgentCard(opts: {
  root: string;
  repo: string;
  agent: NixAgent;
  catalog: NixCatalog;
  tag: string;
  narHash: string;
  storePath?: string;
  sizeBytes: number;
  layerRefs: CardLayerRef[];
  versions: CardVersion[];
}): ArtifactCard {
  const ref: ImageRef = { repo: opts.repo, kind: "agent", name: opts.agent.name, tag: opts.tag };
  const image = formatImageRef(ref);
  const prefix = objectPrefix(ref);
  const avatar = avatarFile(opts.root, opts.agent.name);
  const secrets = opts.agent.stack.flatMap((n) => {
    const layer = opts.agent.layers[n] ?? opts.catalog.layers[n];
    return layer ? layerSecrets(opts.root, layer) : [];
  });
  const seen = new Set<string>();
  const uniqSecrets = secrets.filter((s) => (seen.has(s.name) ? false : (seen.add(s.name), true)));

  return {
    kind: "agent",
    name: opts.agent.name,
    tag: opts.tag,
    description: opts.agent.description,
    repo: opts.repo,
    image,
    avatarUrl: publicObjectUrl(opts.repo, `${prefix}/${avatar.file}`),
    stack: opts.agent.stack,
    depends: [],
    layers: opts.layerRefs,
    secrets: uniqSecrets,
    skills: opts.agent.stack.flatMap((n) => (opts.agent.layers[n]?.skills ?? []).map((s) => s.name)),
    mcp: opts.agent.stack.flatMap((n) => Object.keys(opts.agent.layers[n]?.mcp ?? {})),
    sandbox: { networkAllow: 0, writeAllow: 0 },
    narHash: opts.narHash,
    storePath: opts.storePath,
    sizeBytes: opts.sizeBytes,
    sizeMiB: bytesToMiB(opts.sizeBytes),
    pulls: fakePulls(opts.agent.name, opts.tag),
    versions: opts.versions,
    publishedAt: new Date().toISOString(),
    pullCommand: `kit pull ${image}`,
  };
}

export function layerRef(repo: string, name: string, tag: string, narHash: string): CardLayerRef {
  const image = formatImageRef({ repo, kind: "layer", name, tag });
  const prefix = objectPrefix({ repo, kind: "layer", name, tag });
  return {
    name,
    tag,
    image,
    cardUrl: publicObjectUrl(repo, `${prefix}/index.html`),
    narHash,
  };
}
