import {
  chmodSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import type { S3Client } from "bun";
import { parseCli } from "./cli-args.ts";
import { avatarFile } from "./avatar.ts";
import {
  emptyCatalog,
  upsertCatalogEntry,
  catalogEntryFromCard,
  type ArtifactCard,
  type CardVersion,
  type RepoCatalog,
} from "./card.ts";
import { buildAgentCard, buildLayerCard, layerRef } from "./card-build.ts";
import { renderArtifactCard, renderRepoHome } from "./card-html.ts";
import {
  catalogKey,
  formatImageRef,
  objectPrefix,
  parseImageRef,
  repoIndexKey,
  publicObjectUrl,
  websiteUrl,
  type ImageRef,
} from "./image-ref.ts";
import {
  cacheUrl,
  defaultNixCacheDir,
  nixCopyToBinaryCache,
  syncBinaryCacheToS3,
} from "./nix-cache.ts";
import { cardPullSizes, localClosureFileSize, type CardPullUnit } from "./narinfo.ts";
import { nixBuild } from "./nix-nar.ts";
import {
  flakeInstallable,
  hostNixSystem,
  parseNixSystem,
  stampPublishedCard,
  tryClosureForSystem,
  type NixSystem,
} from "./nix-system.ts";
import { evalAgent, evalCatalog, evalLayer, type NixLayer } from "./nix-eval.ts";
import { resolveNix } from "./nix-bin.ts";
import { $ } from "bun";
import {
  createTransfer,
  formatPushBytes,
  setUnit,
  type TransferState,
} from "./transfer.ts";
import { fetchPublicCatalog, s3ReadText, s3Write, s3ClientForRepo } from "./s3-repo.ts";
import { loadS3Credentials } from "./secretspec-s3.ts";
import {
  listAgents,
  listLayers,
  type AgentInfo,
  type LayerInfo,
} from "./catalog.ts";

export type PublishResult = {
  /** Kit image identity (`https://host/agents/name@tag` or `s3://…/agents/name@tag`). */
  image: string;
  /** Browser URL for the card. Equal to `image` when the repo is https. */
  website: string;
  storePath: string;
  cacheUrl: string;
  uploaded: number;
  layersPublished: string[];
};

export function formatPublishLine(result: PublishResult): string {
  const dest = result.website === result.image
    ? result.website
    : `${result.website} image=${result.image}`;
  return `published ${dest} storePath=${result.storePath} cache=${result.cacheUrl} uploaded=${result.uploaded} layers=${result.layersPublished.join(",") || "(none new)"}`;
}

export { formatPushBytes };

export type PublishLogger = (message: string) => void;

export type LayerFlakeArchive = {
  bytes: Uint8Array;
  narHash: string;
  fileName: string;
};

/** SRI lock from flake prefetch (`hash`) or path-info (array or CppNix 2.19+ map). */
export function lockHashFromNixJson(value: unknown): string | undefined {
  if (!value || typeof value !== "object") return undefined;
  if (Array.isArray(value)) return lockHashFromNixJson(value[0]);
  const rec = value as Record<string, unknown>;
  for (const key of ["hash", "narHash"] as const) {
    const found = rec[key];
    if (typeof found === "string" && found.startsWith("sha256-")) return found;
  }
  for (const nested of Object.values(rec)) {
    if (!nested || typeof nested !== "object") continue;
    const found = lockHashFromNixJson(nested);
    if (found) return found;
  }
  return undefined;
}

/**
 * Make the source tree consumable as a standalone flake.  In particular, do
 * not silently publish a layer which only works because it imports the
 * monorepo's modules.
 */
export async function validateLayerFlake(sourceDir: string, name: string): Promise<void> {
  const root = resolve(sourceDir);
  if (!existsSync(join(root, "flake.nix"))) {
    throw new Error(`layer '${name}' cannot be published: missing flake.nix`);
  }
  const seen = new Set<string>();
  const queue = [join(root, "flake.nix")];
  while (queue.length) {
    const file = resolve(queue.shift()!);
    if (seen.has(file)) continue;
    seen.add(file);
    const body = readFileSync(file, "utf8");
    for (const match of body.matchAll(/\b(?:import|path)\s+(?:"([^"]+)"|'([^']+)'|(\.\.?\/[^\s;,)]+))/g)) {
      const target = resolve(join(file, ".."), match[1] ?? match[2] ?? match[3]!);
      const rel = relative(root, target);
      if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel)) {
        throw new Error(
          `layer '${name}' imports a path outside the layer (${target}); the flake archive must be self-contained`,
        );
      }
      if (existsSync(target) && statSync(target).isFile()) queue.push(target);
    }
  }
  const nix = await resolveNix();
  const result = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes eval --impure --raw --expr ${`builtins.typeOf ((builtins.getFlake "path:${root}").layer)`}`
    .quiet().nothrow();
  if (result.exitCode !== 0 || result.stdout.toString().trim() !== "lambda") {
    throw new Error(`layer '${name}' cannot be published: flake has no evaluable layer output`);
  }
}

/** Nix-style 0555 trees and leftover tmp must not fail a finished archive. */
export function removePublishStaging(path: string): void {
  try {
    if (!existsSync(path)) return;
    chmodTreeWritable(path);
    rmSync(path, { recursive: true, force: true });
  } catch {
    /* leftover staging must not fail publish */
  }
}

function chmodTreeWritable(path: string): void {
  try {
    chmodSync(path, 0o755);
  } catch {
    return;
  }
  try {
    if (!lstatSync(path).isDirectory()) return;
  } catch {
    return;
  }
  for (const name of readdirSync(path)) {
    chmodTreeWritable(join(path, name));
  }
}

/** Create a deterministic gzip archive and its content lock. */
export async function archiveLayerFlake(sourceDir: string, name: string): Promise<LayerFlakeArchive> {
  await validateLayerFlake(sourceDir, name);
  const staging = mkdtempSync(join(tmpdir(), "rig-layer-"));
  const archive = join(staging, "flake.tar.gz");
  try {
    mkdirSync(join(staging, "layer"));
    cpSync(resolve(sourceDir), join(staging, "layer"), { recursive: true });
    const result = Bun.spawnSync([
      "tar", "-czf", archive, "--sort=name", "--mtime=@0",
      "--owner=0", "--group=0", "--numeric-owner", "-C", staging, "layer",
    ], { stdout: "pipe", stderr: "pipe" });
    if (result.exitCode !== 0) {
      throw new Error(`could not archive layer '${name}': ${result.stderr.toString().trim()}`);
    }
    const bytes = new Uint8Array(readFileSync(archive));
    const nix = await resolveNix();
    const source = resolve(sourceDir);
    const locked = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes flake prefetch --json ${`path:${source}`}`
      .quiet().nothrow();
    if (locked.exitCode !== 0) {
      throw new Error(`could not lock layer '${name}': ${locked.stderr.toString().trim()}`);
    }
    let narHash = lockHashFromNixJson(JSON.parse(locked.stdout.toString() || "null"));
    if (!narHash) {
      const hashed = await $`${nix} --extra-experimental-features nix-command hash path ${source}`
        .quiet().nothrow();
      const printed = hashed.stdout.toString().trim();
      if (hashed.exitCode === 0 && printed.startsWith("sha256-")) narHash = printed;
    }
    if (!narHash) throw new Error(`could not lock layer '${name}': Nix returned no narHash`);
    return { bytes, narHash, fileName: "flake.tar.gz" };
  } finally {
    removePublishStaging(staging);
  }
}

type ResolvedLayerSource = { dir: string; ephemeral: boolean };

function safeLayerRel(path: string): string {
  if (!path || isAbsolute(path) || path.split(/[/\\]/).includes("..")) {
    throw new Error(`unsafe layer path '${path}'`);
  }
  return path;
}

/** Directory that already contains this layer's flake, when one is on disk. */
function existingLayerSource(root: string, layer: Pick<NixLayer, "name" | "dir">): string | undefined {
  if (layer.dir && existsSync(layer.dir)) return layer.dir;
  const checkout = join(root, "layers", layer.name);
  if (existsSync(join(checkout, "flake.nix"))) return checkout;
  return undefined;
}

function lockedInputUrl(locked: Record<string, unknown>): string | undefined {
  if (typeof locked.url === "string" && locked.url.length > 0) return locked.url;
  if (
    locked.type === "github" &&
    typeof locked.owner === "string" &&
    typeof locked.repo === "string" &&
    typeof locked.rev === "string"
  ) {
    return `github:${locked.owner}/${locked.repo}/${locked.rev}`;
  }
  return undefined;
}

/** Store path of this layer's flake input, when the workspace lock names one. */
async function prefetchLockedLayerInput(root: string, name: string): Promise<string | undefined> {
  const lockPath = join(root, "flake.lock");
  if (!existsSync(lockPath)) return undefined;
  let locked: Record<string, unknown> | undefined;
  try {
    const lock = JSON.parse(readFileSync(lockPath, "utf8")) as {
      nodes?: Record<string, { locked?: Record<string, unknown> }>;
    };
    locked = lock.nodes?.[name]?.locked;
  } catch {
    return undefined;
  }
  if (!locked) return undefined;
  if (locked.type === "path" && typeof locked.path === "string" && existsSync(join(locked.path, "flake.nix"))) {
    return locked.path;
  }
  const url = lockedInputUrl(locked);
  if (!url) return undefined;
  const nix = await resolveNix();
  const result = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes flake prefetch --json ${url}`
    .quiet().nothrow();
  if (result.exitCode !== 0) return undefined;
  let storePath: string | undefined;
  try {
    const parsed = JSON.parse(result.stdout.toString() || "null") as { storePath?: string };
    storePath = parsed.storePath;
  } catch {
    return undefined;
  }
  if (storePath && existsSync(join(storePath, "flake.nix"))) return storePath;
  return undefined;
}

function assertReconstructable(layer: NixLayer): void {
  const blocked =
    layer.packages.length > 0 ||
    Object.keys(layer.mcp ?? {}).length > 0 ||
    Object.keys(layer.models?.providers ?? {}).length > 0 ||
    Boolean(layer.models?.default) ||
    Boolean(layer.triggerProvider) ||
    Object.keys(layer.triggers ?? {}).length > 0 ||
    Object.keys(layer.scripts ?? {}).length > 0;
  if (blocked) {
    throw new Error(
      `layer '${layer.name}' source directory is missing; cannot publish a flake archive`,
    );
  }
}

/**
 * Skill-only layers are fully described by the eval export (pinned skills and
 * copied files). Write that as a self-contained flake when no source tree exists.
 */
function materializeLayerSource(layer: NixLayer): string {
  assertReconstructable(layer);
  if (!/^[A-Za-z_][A-Za-z0-9_-]*$/.test(layer.name)) {
    throw new Error(`unsafe layer name '${layer.name}'`);
  }
  const dir = mkdtempSync(join(tmpdir(), "rig-layer-src-"));
  const skills = (layer.skills ?? []).map((skill) => {
    safeLayerRel(skill.name);
    let path: string | null = null;
    if (skill.path) {
      if (!existsSync(skill.path)) {
        throw new Error(`layer '${layer.name}' skill '${skill.name}' source is missing`);
      }
      const rel = statSync(skill.path).isDirectory()
        ? `skills/${skill.name}`
        : `skills/${skill.name}/${basename(skill.path)}`;
      mkdirSync(dirname(join(dir, rel)), { recursive: true });
      cpSync(skill.path, join(dir, rel), { recursive: true });
      path = rel;
    }
    return {
      name: skill.name,
      repo: skill.repo,
      skill: skill.skill,
      rev: skill.rev,
      hash: skill.hash,
      path,
    };
  });
  const files: Record<string, { source: string; mergeable: boolean }> = {};
  for (const file of layer.files ?? []) {
    const rel = `files/${safeLayerRel(file.path)}`;
    if (!existsSync(file.source)) {
      throw new Error(`layer '${layer.name}' file '${file.path}' source is missing`);
    }
    mkdirSync(dirname(join(dir, rel)), { recursive: true });
    cpSync(file.source, join(dir, rel), { recursive: true });
    files[file.path] = { source: rel, mergeable: file.mergeable };
  }
  const spec = {
    description: layer.description ?? "",
    compose: layer.depends ?? layer.compose ?? [],
    skills,
    files,
    hooks: layer.hooks ?? [],
    secrets: layer.secrets ?? {},
    sandbox: layer.sandbox ?? {
      networkAllow: [],
      networkDeny: [],
      fsWriteAllow: [],
      fsWriteDeny: [],
    },
  };
  writeFileSync(join(dir, "spec.json"), JSON.stringify(spec));
  writeFileSync(join(dir, "flake.nix"), `{
  description = "rig layer";
  outputs = { self, ... }: {
    layer = import ./default.nix;
  };
}
`);
  writeFileSync(join(dir, "default.nix"), `{ lib, layers, ... }:
let
  spec = builtins.fromJSON (builtins.readFile ./spec.json);
  rel = p: ./. + ("/" + p);
  skill = s: {
    inherit (s) name;
  }
  // lib.optionalAttrs (s.repo != null) { inherit (s) repo; }
  // lib.optionalAttrs (s.skill != null) { inherit (s) skill; }
  // lib.optionalAttrs (s.rev != null) { inherit (s) rev; }
  // lib.optionalAttrs (s.hash != null) { inherit (s) hash; }
  // lib.optionalAttrs (s.path != null) { path = rel s.path; };
  file = f: {
    source = rel f.source;
    mergeable = f.mergeable;
  };
in
{
  description = spec.description;
  skills = map skill spec.skills;
  sandbox = {
    network.allow = spec.sandbox.networkAllow;
    network.deny = spec.sandbox.networkDeny;
    fs.writeAllow = spec.sandbox.fsWriteAllow;
    fs.writeDeny = spec.sandbox.fsWriteDeny;
  };
}
// lib.optionalAttrs (spec.compose != [ ]) {
  compose = map (name: layers.\${name}) spec.compose;
}
// lib.optionalAttrs (spec.files != { }) {
  files = lib.mapAttrs (_: file) spec.files;
}
// lib.optionalAttrs (spec.hooks != [ ]) {
  hooks = spec.hooks;
}
// lib.optionalAttrs (spec.secrets != { }) {
  secrets = spec.secrets;
}
`);
  return dir;
}

/** Source tree for the published flake. Never skip the archive. */
export async function resolveLayerSource(root: string, layer: NixLayer): Promise<ResolvedLayerSource> {
  const present = existingLayerSource(root, layer);
  if (present) return { dir: present, ephemeral: false };
  const locked = await prefetchLockedLayerInput(root, layer.name);
  if (locked) return { dir: locked, ephemeral: false };
  return { dir: materializeLayerSource(layer), ephemeral: true };
}

async function archiveResolvedLayer(root: string, layer: NixLayer): Promise<LayerFlakeArchive> {
  const source = await resolveLayerSource(root, layer);
  try {
    return await archiveLayerFlake(source.dir, layer.name);
  } finally {
    if (source.ephemeral) removePublishStaging(source.dir);
  }
}

export function defaultPublishLog(message: string): void {
  console.error(`rig: ${message}`);
}

export type LoadCatalogOpts = {
  fetchPublic?: (repo: string) => Promise<string | null>;
  readText?: (client: S3Client, key: string) => Promise<string | null>;
};

/** Merge base for repo home / catalog.json. Prefer public HTTPS (Garage website). */
export async function loadCatalog(
  client: S3Client,
  repo: string,
  opts: LoadCatalogOpts = {},
): Promise<RepoCatalog> {
  const fetchPublic = opts.fetchPublic ?? fetchPublicCatalog;
  const readText = opts.readText ?? s3ReadText;
  const publicRaw = await fetchPublic(repo);
  if (publicRaw) return JSON.parse(publicRaw) as RepoCatalog;
  const raw = await readText(client, catalogKey(repo));
  if (!raw) return emptyCatalog(repo);
  return JSON.parse(raw) as RepoCatalog;
}

function versionsFor(catalog: RepoCatalog, kind: "agent" | "layer", name: string): CardVersion[] {
  const list = kind === "agent" ? catalog.agents : catalog.layers;
  return list.find((e) => e.name === name)?.versions ?? [];
}

function isRepoHostedAvatar(avatarUrl: string, repo: string): boolean {
  try {
    const repoUrl = repo.startsWith("http") ? repo : `https://${repo}`;
    return new URL(avatarUrl).host === new URL(repoUrl).host;
  } catch {
    return false;
  }
}

/** Copy a card onto another tag without leaving the source tag in @latest JSON. */
export function retargetCard(card: ArtifactCard, ref: ImageRef): ArtifactCard {
  const image = formatImageRef(ref);
  const avatarName = card.avatarUrl.split("/").pop() || "avatar.svg";
  const avatarUrl = isRepoHostedAvatar(card.avatarUrl, ref.repo)
    ? publicObjectUrl(ref.repo, `${objectPrefix(ref)}/${avatarName}`)
    : card.avatarUrl;
  return {
    ...card,
    tag: ref.tag,
    image,
    avatarUrl,
    pullCommand: `rig pull ${image}`,
    ...(card.flake && card.repo === ref.repo
      ? {
          flake: {
            ...card.flake,
            url: publicObjectUrl(
              ref.repo,
              `${objectPrefix(ref)}/${card.flake.url.split("/").pop()}`,
            ),
          },
        }
      : {}),
    runCommands: card.runCommands.map((cmd) =>
      cmd.label === "Pull" ? { ...cmd, command: `rig pull ${image}` } : cmd,
    ),
  };
}

async function writeCardObjects(
  client: S3Client,
  root: string,
  ref: ImageRef,
  card: ArtifactCard,
  opts: { mirrorLatest?: boolean } = {},
): Promise<void> {
  const prefix = objectPrefix(ref);
  const html = renderArtifactCard(card);
  await s3Write(client, `${prefix}/card.json`, JSON.stringify(card, null, 2), "application/json");
  await s3Write(client, prefix, html, "text/html; charset=utf-8");
  const avatar = avatarFile(root, ref.name);
  await s3Write(client, `${prefix}/${avatar.file}`, avatar.bytes, avatar.type);
  const mirrorLatest = opts.mirrorLatest ?? ref.tag !== "latest";
  if (mirrorLatest && ref.tag !== "latest") {
    const latestRef = { ...ref, tag: "latest" };
    const latestCard = retargetCard(card, latestRef);
    const latestPrefix = objectPrefix(latestRef);
    const latestHtml = renderArtifactCard(latestCard);
    await s3Write(client, `${latestPrefix}/card.json`, JSON.stringify(latestCard, null, 2), "application/json");
    await s3Write(client, latestPrefix, latestHtml, "text/html; charset=utf-8");
    await s3Write(client, `${latestPrefix}/${avatar.file}`, avatar.bytes, avatar.type);
  }
}

/** Small card.json GET — used to skip unchanged publish without touching the cache. */
export async function readRemoteCard(
  client: S3Client,
  ref: ImageRef,
): Promise<ArtifactCard | null> {
  const raw = await s3ReadText(client, `${objectPrefix(ref)}/card.json`);
  if (!raw) return null;
  return JSON.parse(raw) as ArtifactCard;
}

/** True when the remote card already has this system's store path. */
export function samePublishedStore(
  remote: ArtifactCard | null,
  storePath: string,
  system: NixSystem = hostNixSystem(),
  materializeStorePath?: string,
): boolean {
  if (!remote) return false;
  const existing = tryClosureForSystem(remote, system);
  if (!storePath) return !existing?.storePath;
  if (existing?.storePath !== storePath) return false;
  if (materializeStorePath !== undefined) {
    return (existing.materializeStorePath ?? "") === materializeStorePath;
  }
  return true;
}

export async function writeRepoHome(client: S3Client, root: string, catalog: RepoCatalog): Promise<void> {
  await s3Write(client, catalogKey(catalog.repo), JSON.stringify(catalog, null, 2), "application/json");
  await s3Write(client, repoIndexKey(catalog.repo), renderRepoHome(catalog), "text/html; charset=utf-8");
  const avatar = avatarFile(root, "repo");
  const { bucketPrefix } = (await import("./image-ref.ts")).splitS3Repo(catalog.repo);
  const key = bucketPrefix ? `${bucketPrefix}/avatar.png` : "avatar.png";
  await s3Write(client, key, avatar.bytes, avatar.type);
}

export type PublishOpts = {
  onTransfer?: (state: TransferState) => void;
  nixBuild?: (installable: string) => Promise<string>;
  /** Override catalog load (tests / Garage website HTTPS). */
  loadCatalog?: (
    client: S3Client,
    repo: string,
  ) => Promise<RepoCatalog>;
  /**
   * Tags to write when storePath changes vs @latest (default: the image ref's tag).
   * Unchanged images skip cache and do not create new SHA tags.
   */
  tags?: string[];
  /** Target Nix system. Default: this host. Cross uses `.#cross.<system>.*`. */
  system?: NixSystem;
};

export type PublishAllArgs =
  | { mode: "one"; image: string; system?: NixSystem }
  | { mode: "all"; repo: string; tags: string[]; system?: NixSystem };

export function parsePublishArgs(args: string[]): PublishAllArgs {
  const { values, positionals } = parseCli(args, {
    all: { type: "boolean" },
    tag: { type: "string", multiple: true },
    system: { type: "string" },
  });
  const tags = values.tag ?? [];
  const system = values.system ? parseNixSystem(values.system) : undefined;
  if (values.all) {
    const repo = positionals[0];
    if (!repo) throw new Error("publish --all requires a repository (https://repo.slopkit.dev)");
    if (positionals.length > 1) {
      throw new Error(`publish --all extra arguments: ${positionals.slice(1).join(" ")}`);
    }
    return { mode: "all", repo, tags: tags.length > 0 ? tags : ["latest"], ...(system ? { system } : {}) };
  }
  if (tags.length > 0) throw new Error("publish --tag requires --all");
  const image = positionals[0];
  if (!image) throw new Error("publish requires an image or --all <repo>");
  return { mode: "one", image, ...(system ? { system } : {}) };
}

/**
 * One URL per layer/agent. Extra `--tag` values are not separate publishes —
 * they are written only when that image's storePath changes vs @latest.
 */
export function catalogPublishImages(
  repo: string,
  _tags: string[],
  layers: Array<Pick<LayerInfo, "name">>,
  agents: Array<Pick<AgentInfo, "name">>,
): string[] {
  const base = repo.replace(/\/$/, "");
  const images: string[] = [];
  for (const layer of layers) {
    images.push(`${base}/layers/${layer.name}@latest`);
  }
  for (const agent of agents) {
    images.push(`${base}/agents/${agent.name}@latest`);
  }
  return images;
}

/** Dedupe tags, keep order; empty → ["latest"]. */
export function normalizePublishTags(tags: string[]): string[] {
  const out: string[] = [];
  for (const tag of tags) {
    if (tag && !out.includes(tag)) out.push(tag);
  }
  return out.length > 0 ? out : ["latest"];
}

/** Layer roots first, then agent root, then home — shared NARs stay with the first unit. */
export function agentPublishPullUnits(
  layers: { name: string; storePath: string }[],
  storePath: string,
  materializePath: string,
): CardPullUnit[] {
  return [
    ...layers,
    { name: "root", storePath },
    { name: "home", storePath: materializePath },
  ];
}

export type PublishAllDeps = {
  listLayers?: (root: string) => Promise<LayerInfo[]>;
  listAgents?: (root: string) => Promise<AgentInfo[]>;
  publishImage?: (
    root: string,
    image: string,
    tags?: string[],
  ) => Promise<PublishResult>;
  system?: NixSystem;
};

export async function publishAll(
  root: string,
  repo: string,
  tags: string[],
  deps: PublishAllDeps = {},
): Promise<PublishResult[]> {
  const layers = await (deps.listLayers ?? listLayers)(root);
  const agents = await (deps.listAgents ?? listAgents)(root);
  const publishTags = normalizePublishTags(tags);
  const images = catalogPublishImages(repo, publishTags, layers, agents);
  const publish =
    deps.publishImage ??
    ((r, image, t) =>
      publishImage(r, image, undefined, undefined, { tags: t, system: deps.system }));
  const results: PublishResult[] = [];
  for (const image of images) {
    results.push(await publish(root, image, publishTags));
  }
  return results;
}

async function pushPathsToCache(
  client: S3Client,
  repo: string,
  storePaths: string[],
  log: PublishLogger,
): Promise<{ uploaded: number }> {
  const cacheDir = defaultNixCacheDir();
  await nixCopyToBinaryCache(cacheDir, storePaths, log);
  return syncBinaryCacheToS3(client, repo, cacheDir, log);
}

export async function publishLayerImage(opts: {
  root: string;
  client: S3Client;
  repo: string;
  name: string;
  tag: string;
  /** All tags to write on change; compared against @latest. Default: [tag]. */
  tags?: string[];
  catalog: RepoCatalog;
  log?: PublishLogger;
  onStatus?: (status: "building" | "pushing" | "done" | "skipped", sizeBytes?: number) => void;
  nixBuild?: (installable: string) => Promise<string>;
  evalLayer?: (root: string, name: string) => Promise<NixLayer>;
  cachePullSize?: (storePath: string) => Promise<number>;
  pushStorePaths?: (storePaths: string[]) => Promise<{ uploaded: number }>;
  archiveLayer?: (
    sourceDir: string,
    name: string,
  ) => Promise<LayerFlakeArchive> | LayerFlakeArchive;
  readRemoteCard?: (ref: ImageRef) => Promise<ArtifactCard | null>;
  system?: NixSystem;
}): Promise<{
  ref: ImageRef;
  storePath: string;
  uploaded: number;
  card: ArtifactCard;
  unchanged: boolean;
}> {
  const log = opts.log ?? defaultPublishLog;
  const build = opts.nixBuild ?? nixBuild;
  const loadLayer = opts.evalLayer ?? evalLayer;
  const loadRemote = opts.readRemoteCard ?? ((r: ImageRef) => readRemoteCard(opts.client, r));
  const tagsToWrite = normalizePublishTags(opts.tags ?? [opts.tag]);
  const system = opts.system ?? hostNixSystem();
  log(`layer ${opts.name}: evaluating`);
  const layer = await loadLayer(opts.root, opts.name);
  const substituter = cacheUrl(opts.repo);
  const ref: ImageRef = { repo: opts.repo, kind: "layer", name: opts.name, tag: opts.tag };
  const latestRef: ImageRef = { ...ref, tag: "latest" };
  const versions = versionsFor(opts.catalog, "layer", opts.name);

  let storePath = "";
  let sizeBytes = 0;
  let uploaded = 0;
  if (layer.packages.length > 0) {
    opts.onStatus?.("building");
    storePath = await build(flakeInstallable(opts.root, `layers-${opts.name}-root`, system));
  }

  // Tag-on-change: skip when @latest already has this store and a flake archive.
  const remoteLatest = await loadRemote(latestRef);
  if (samePublishedStore(remoteLatest, storePath, system) && remoteLatest?.flake) {
    log(`layer ${opts.name}: unchanged (${storePath || "no storePath"})`);
    opts.onStatus?.("skipped", sizeBytes || remoteLatest?.sizeBytes || 0);
    return {
      ref: latestRef,
      storePath,
      uploaded: 0,
      card: remoteLatest,
      unchanged: true,
    };
  }

  const archive = opts.archiveLayer
    ? await opts.archiveLayer(layer.dir, opts.name)
    : await archiveResolvedLayer(opts.root, layer);

  if (layer.packages.length > 0) {
    opts.onStatus?.("pushing");
    const push = opts.pushStorePaths ?? ((paths: string[]) => pushPathsToCache(opts.client, opts.repo, paths, log));
    ({ uploaded } = await push([storePath]));
    const sizeOf =
      opts.cachePullSize ??
      (async (path: string) => localClosureFileSize(defaultNixCacheDir(), path));
    sizeBytes = await sizeOf(storePath);
    opts.onStatus?.(uploaded > 0 ? "done" : "skipped", sizeBytes);
  } else {
    opts.onStatus?.("skipped", 0);
  }

  const publishedAt = new Date().toISOString();
  const newVersions: CardVersion[] = tagsToWrite.map((tag) => ({
    tag,
    publishedAt,
    sizeBytes,
    pulls: 0,
  }));
  const nextVersions = [
    ...newVersions,
    ...versions.filter((v) => !tagsToWrite.includes(v.tag)),
  ];
  const mirrorLatest = !tagsToWrite.includes("latest");
  let card: ArtifactCard | null = null;
  for (const tag of tagsToWrite) {
    const tagRef: ImageRef = { ...ref, tag };
    card = stampPublishedCard(
      buildLayerCard({
        root: opts.root,
        repo: opts.repo,
        layer,
        tag,
        storePath: storePath || undefined,
        cacheUrl: substituter,
        sizeBytes,
        versions: nextVersions,
        flake: {
          url: publicObjectUrl(opts.repo, `${objectPrefix(tagRef)}/${archive.fileName}`),
          narHash: archive.narHash,
        },
      }),
      system,
      { storePath: storePath || undefined, sizeBytes },
      remoteLatest,
    );
    log(`layer ${opts.name}: writing card @${tag}`);
    await s3Write(opts.client, `${objectPrefix(tagRef)}/${archive.fileName}`, archive.bytes, "application/gzip");
    if (mirrorLatest && tag === tagsToWrite[tagsToWrite.length - 1] && tag !== "latest") {
      await s3Write(
        opts.client,
        `${objectPrefix({ ...tagRef, tag: "latest" })}/${archive.fileName}`,
        archive.bytes,
        "application/gzip",
      );
    }
    await writeCardObjects(opts.client, opts.root, tagRef, card, {
      mirrorLatest: mirrorLatest && tag === tagsToWrite[tagsToWrite.length - 1],
    });
  }
  upsertCatalogEntry(opts.catalog, catalogEntryFromCard(card!));
  return { ref: { ...ref, tag: tagsToWrite[0]! }, storePath, uploaded, card: card!, unchanged: false };
}

export async function publishImage(
  root: string,
  image: string,
  client?: S3Client,
  log: PublishLogger = defaultPublishLog,
  opts: PublishOpts = {},
): Promise<PublishResult> {
  const ref = parseImageRef(image);
  const build = opts.nixBuild ?? nixBuild;
  const tagsToWrite = normalizePublishTags(opts.tags ?? [ref.tag]);
  const system = opts.system ?? hostNixSystem();
  log(`push ${formatImageRef(ref)}`);
  if (!client) log("loading S3 credentials");
  const creds = client ? null : await loadS3Credentials(root);
  const s3 = client ?? s3ClientForRepo(ref.repo, creds!);
  log(`loading catalog from ${ref.repo}`);
  const catalog = await (opts.loadCatalog ?? loadCatalog)(s3, ref.repo);
  const substituter = cacheUrl(ref.repo);

  if (ref.kind === "layer") {
    let state = createTransfer("push", formatImageRef(ref), [ref.name]);
    const apply = (status: "building" | "pushing" | "done" | "skipped", sizeBytes?: number) => {
      state = setUnit(state, ref.name, { status, sizeBytes });
      opts.onTransfer?.(state);
    };
    opts.onTransfer?.(state);
    const published = await publishLayerImage({
      root,
      client: s3,
      repo: ref.repo,
      name: ref.name,
      tag: ref.tag,
      tags: tagsToWrite,
      catalog,
      log,
      onStatus: apply,
      nixBuild: build,
      system,
    });
    if (!published.unchanged) {
      log("writing catalog");
      await writeRepoHome(s3, root, catalog);
    }
    return {
      image: formatImageRef(published.ref),
      website: websiteUrl(published.ref),
      storePath: published.storePath,
      cacheUrl: substituter,
      uploaded: published.uploaded,
      layersPublished: [published.ref.name],
    };
  }

  log(`evaluating agent ${ref.name}`);
  const nixCatalog = await evalCatalog(root);
  const agent = await evalAgent(root, ref.name);
  const layerNames = [...new Set(agent.compose)];
  const unitNames = [...layerNames, "root", "home"];
  let state = createTransfer("push", formatImageRef(ref), unitNames);
  const apply = (
    name: string,
    status: "building" | "pushing" | "done" | "skipped",
    sizeBytes?: number,
  ) => {
    state = setUnit(state, name, { status, sizeBytes });
    opts.onTransfer?.(state);
  };
  opts.onTransfer?.(state);

  const layerWork = Promise.all(
    layerNames.map((layerName) =>
      publishLayerImage({
        root,
        client: s3,
        repo: ref.repo,
        name: layerName,
        tag: ref.tag,
        tags: tagsToWrite,
        catalog,
        log,
        nixBuild: build,
        onStatus: (status, sizeBytes) => apply(layerName, status, sizeBytes),
        system,
      }),
    ),
  );

  apply("root", "building");
  apply("home", "building");
  const [layerResults, storePath, materializePath] = await Promise.all([
    layerWork,
    build(flakeInstallable(root, `agents-${ref.name}-root`, system)),
    build(flakeInstallable(root, `agents-${ref.name}`, system)),
  ]);
  const latestRef: ImageRef = { ...ref, tag: "latest" };
  const remoteLatest = await readRemoteCard(s3, latestRef);
  if (samePublishedStore(remoteLatest, storePath, system, materializePath)) {
    log(`agent ${ref.name}: unchanged (${storePath})`);
    apply("root", "skipped");
    apply("home", "skipped");
    const layersPublished = layerResults
      .filter((published) => published.uploaded > 0)
      .map((published) => published.ref.name);
    const uploaded = layerResults.reduce((sum, published) => sum + published.uploaded, 0);
    if (layerResults.some((published) => !published.unchanged)) {
      log("writing catalog");
      await writeRepoHome(s3, root, catalog);
    }
    return {
      image: formatImageRef(latestRef),
      website: websiteUrl(latestRef),
      storePath,
      cacheUrl: substituter,
      uploaded,
      layersPublished,
    };
  }

  apply("root", "pushing");
  apply("home", "pushing");
  const [rootPush, homePush] = await Promise.all([
    pushPathsToCache(s3, ref.repo, [storePath], log),
    pushPathsToCache(s3, ref.repo, [materializePath], log),
  ]);
  const cacheDir = defaultNixCacheDir();
  const sizes = cardPullSizes(
    cacheDir,
    agentPublishPullUnits(
      layerResults
        .filter((published) => published.storePath)
        .map((published) => ({ name: published.ref.name, storePath: published.storePath })),
      storePath,
      materializePath,
    ),
  );
  const { sizeByName, sizeBytes, homeSizeBytes } = sizes;
  apply("root", rootPush.uploaded > 0 ? "done" : "skipped", sizeByName.get("root") ?? sizeBytes - homeSizeBytes);
  apply("home", homePush.uploaded > 0 ? "done" : "skipped", homeSizeBytes);
  for (const published of layerResults) {
    const layerSize = sizeByName.get(published.ref.name);
    if (layerSize != null) apply(published.ref.name, published.uploaded > 0 ? "done" : "skipped", layerSize);
  }

  const primaryTag = tagsToWrite.includes("latest") ? "latest" : tagsToWrite[0]!;
  const layersPublished = layerResults
    .filter((published) => published.uploaded > 0)
    .map((published) => published.ref.name);
  const uploaded =
    layerResults.reduce((sum, published) => sum + published.uploaded, 0) +
    rootPush.uploaded +
    homePush.uploaded;

  const versions = versionsFor(catalog, "agent", ref.name);
  const publishedAt = new Date().toISOString();
  const newVersions: CardVersion[] = tagsToWrite.map((tag) => ({
    tag,
    publishedAt,
    sizeBytes,
    pulls: 0,
  }));
  const nextVersions = [
    ...newVersions,
    ...versions.filter((v) => !tagsToWrite.includes(v.tag)),
  ];
  const mirrorLatest = !tagsToWrite.includes("latest");
  let card: ArtifactCard | null = null;
  for (const tag of tagsToWrite) {
    card = stampPublishedCard(
      buildAgentCard({
        root,
        repo: ref.repo,
        agent,
        catalog: nixCatalog,
        tag,
        storePath,
        materializeStorePath: materializePath,
        cacheUrl: substituter,
        sizeBytes,
        homeSizeBytes,
        layerRefs: layerResults.map((published) =>
          layerRef(
            ref.repo,
            published.ref.name,
            tag,
            published.storePath,
            sizeByName.get(published.ref.name) ?? published.card.sizeBytes,
          ),
        ),
        versions: nextVersions,
      }),
      system,
      {
        storePath,
        materializeStorePath: materializePath,
        sizeBytes,
        homeSizeBytes,
        layers: Object.fromEntries(
          layerResults
            .filter((published) => published.storePath)
            .map((published) => [
              published.ref.name,
              {
                storePath: published.storePath,
                sizeBytes: sizeByName.get(published.ref.name) ?? published.card.sizeBytes,
              },
            ]),
        ),
      },
      remoteLatest,
    );
    log(`writing card @${tag}`);
    await writeCardObjects(s3, root, { ...ref, tag }, card, {
      mirrorLatest: mirrorLatest && tag === tagsToWrite[tagsToWrite.length - 1],
    });
  }
  upsertCatalogEntry(catalog, catalogEntryFromCard(card!));
  log("writing catalog");
  await writeRepoHome(s3, root, catalog);
  return {
    image: formatImageRef({ ...ref, tag: primaryTag }),
    website: websiteUrl({ ...ref, tag: primaryTag }),
    storePath,
    cacheUrl: substituter,
    uploaded,
    layersPublished,
  };
}

export function readLocalCard(path: string): ArtifactCard {
  return JSON.parse(readFileSync(path, "utf8")) as ArtifactCard;
}
