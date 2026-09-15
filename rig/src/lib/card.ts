import type { CardSystems } from "./nix-system.ts";

export type CardSecret = {
  name: string;
  required: boolean;
  description?: string;
};

export type CardSkill = {
  name: string;
  repo?: string | null;
  skill?: string | null;
  rev?: string | null;
  hash?: string | null;
  /** Browser URL for the pinned skill source, when we can derive one. */
  url?: string | null;
};

export type CardHook = {
  id: string;
  command: string;
};

export type CardMcp = {
  name: string;
  description: string;
  command: string;
};

export type CardModels = {
  default: string | null;
  providers: { name: string; kind: string; models: string[] }[];
};

export type CardRunCommand = {
  label: string;
  command: string;
};

export type CardLayerRef = {
  name: string;
  tag: string;
  image: string;
  cardUrl: string;
  /** Layer session-root store path when this layer has packages. */
  storePath?: string;
  /** Compressed unique NAR download for this layer on this card (FileSize). */
  sizeBytes?: number;
  /** @deprecated unused — store paths are the cache key */
  narHash?: string;
  description?: string;
  depends?: string[];
  packages?: string[];
  scripts?: string[];
  skills?: CardSkill[];
  models?: CardModels;
  mcp?: CardMcp[];
  secrets?: CardSecret[];
  hooks?: CardHook[];
  files?: string[];
  sandbox?: { networkAllow: string[]; writeAllow: string[] };
};

export type CardVersion = {
  tag: string;
  publishedAt: string;
  sizeBytes: number;
  pulls: number;
};

export type ArtifactCard = {
  kind: "agent" | "layer";
  name: string;
  tag: string;
  description: string;
  repo: string;
  image: string;
  avatarUrl: string;
  compose: string[];
  depends: string[];
  layers: CardLayerRef[];
  secrets: CardSecret[];
  skills: string[];
  mcp: string[];
  sandbox: { networkAllow: number; writeAllow: number };
  packages?: string[];
  hooks?: CardHook[];
  scripts?: string[];
  files?: string[];
  skillDetails?: CardSkill[];
  mcpServers?: CardMcp[];
  modelsInfo?: CardModels;
  sandboxRules?: { networkAllow: string[]; writeAllow: string[] };
  harnesses?: string[];
  defaultModel?: string | null;
  runCommands?: CardRunCommand[];
  /** Session-root store path. Pull key for `nix copy`. Omitted on package-less layers. */
  storePath?: string;
  materializeStorePath?: string;
  /** Unique FileSize of home NARs not already in the session root. Agents only. */
  homeSizeBytes?: number;
  /** Nix system of the top-level storePath. Set on every published card. */
  system?: string;
  /** Per-system closures for the same name@tag. Pull uses the host entry. */
  systems?: CardSystems;
  cacheUrl?: string;
  narHash?: string;
  /** @deprecated unused — materialize is a store path in the cache */
  materializeNarHash?: string;
  /** Compressed unique NAR download for a fresh pull (`FileSize`). Agents: unique(root∪home). */
  sizeBytes: number;
  sizeMiB: number;
  pulls: number;
  versions: CardVersion[];
  publishedAt: string;
  pullCommand: string;
  /** Published, self-contained layer composition flake. */
  flake?: {
    url: string;
    narHash: string;
  };
};

export type RepoCatalogEntry = {
  kind: "agent" | "layer";
  name: string;
  latest: string;
  description: string;
  image: string;
  avatarUrl: string;
  sizeBytes: number;
  pulls: number;
  versions: CardVersion[];
  compose?: string[];
  depends?: string[];
  skills?: string[];
  packages?: string[];
  mcp?: string[];
};

export type RepoCatalog = {
  repo: string;
  updatedAt: string;
  agents: RepoCatalogEntry[];
  layers: RepoCatalogEntry[];
};

/** Stable fake pull counter until the repo records real traffic. */
export function fakePulls(name: string, tag: string): number {
  let h = 2166136261;
  const s = `${name}@${tag}`;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return 120 + (h >>> 0) % 9800;
}

export function bytesToMiB(bytes: number): number {
  return Math.round((bytes / (1024 * 1024)) * 10) / 10;
}

export function upsertCatalogEntry(
  catalog: RepoCatalog,
  entry: RepoCatalogEntry,
): RepoCatalog {
  const list = entry.kind === "agent" ? catalog.agents : catalog.layers;
  const idx = list.findIndex((e) => e.name === entry.name);
  if (idx === -1) list.push(entry);
  else list[idx] = entry;
  list.sort((a, b) => a.name.localeCompare(b.name));
  catalog.updatedAt = new Date().toISOString();
  return catalog;
}

export function emptyCatalog(repo: string): RepoCatalog {
  return { repo, updatedAt: new Date().toISOString(), agents: [], layers: [] };
}

export function catalogEntryFromCard(card: ArtifactCard): RepoCatalogEntry {
  return {
    kind: card.kind,
    name: card.name,
    latest: card.tag,
    description: card.description,
    image: card.image,
    avatarUrl: card.avatarUrl,
    sizeBytes: card.sizeBytes,
    pulls: card.pulls,
    versions: card.versions,
    compose: card.compose,
    depends: card.depends,
    skills: card.skills,
    packages: card.packages,
    mcp: card.mcp,
  };
}
