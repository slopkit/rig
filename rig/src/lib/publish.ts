import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { S3Client } from "bun";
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
  websiteUrl,
  type ImageRef,
} from "./image-ref.ts";
import {
  cacheUrl,
  nixCopyToBinaryCache,
  syncBinaryCacheToS3,
} from "./nix-cache.ts";
import { nixBuild, pathClosureSize } from "./nix-nar.ts";
import { evalAgent, evalCatalog, evalLayer, type NixLayer } from "./nix-eval.ts";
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

async function writeCardObjects(
  client: S3Client,
  root: string,
  ref: ImageRef,
  card: ArtifactCard,
): Promise<void> {
  const prefix = objectPrefix(ref);
  const html = renderArtifactCard(card);
  await s3Write(client, `${prefix}/card.json`, JSON.stringify(card, null, 2), "application/json");
  await s3Write(client, prefix, html, "text/html; charset=utf-8");
  const avatar = avatarFile(root, ref.name);
  await s3Write(client, `${prefix}/${avatar.file}`, avatar.bytes, avatar.type);
  if (ref.tag === "latest" || ref.tag) {
    const latestRef = { ...ref, tag: "latest" };
    const latestPrefix = objectPrefix(latestRef);
    if (latestPrefix !== prefix) {
      await s3Write(client, `${latestPrefix}/card.json`, JSON.stringify(card, null, 2), "application/json");
      await s3Write(client, latestPrefix, html, "text/html; charset=utf-8");
      await s3Write(client, `${latestPrefix}/${avatar.file}`, avatar.bytes, avatar.type);
    }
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

/** True when the remote card already points at the same store path we would publish. */
export function samePublishedStore(
  remote: ArtifactCard | null,
  storePath: string,
): boolean {
  if (!remote) return false;
  if (!storePath) return !remote.storePath;
  return remote.storePath === storePath;
}

async function writeRepoHome(client: S3Client, root: string, catalog: RepoCatalog): Promise<void> {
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
};

export type PublishAllArgs =
  | { mode: "one"; image: string }
  | { mode: "all"; repo: string; tags: string[] };

export function parsePublishArgs(args: string[]): PublishAllArgs {
  const tags: string[] = [];
  const rest: string[] = [];
  let all = false;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!;
    if (arg === "--all") {
      all = true;
      continue;
    }
    if (arg === "--tag" && args[i + 1]) {
      tags.push(args[++i]!);
      continue;
    }
    if (arg.startsWith("--tag=") && arg.length > "--tag=".length) {
      tags.push(arg.slice("--tag=".length));
      continue;
    }
    rest.push(arg);
  }
  if (all) {
    const repo = rest[0];
    if (!repo) throw new Error("publish --all requires a repository (https://repo.slopkit.dev)");
    if (rest.length > 1) {
      throw new Error(`publish --all extra arguments: ${rest.slice(1).join(" ")}`);
    }
    return { mode: "all", repo, tags: tags.length > 0 ? tags : ["latest"] };
  }
  if (tags.length > 0) throw new Error("publish --tag requires --all");
  const image = rest[0];
  if (!image) throw new Error("publish requires an image or --all <repo>");
  return { mode: "one", image };
}

/** Layer images first, then agents; each name at every tag. */
export function catalogPublishImages(
  repo: string,
  tags: string[],
  layers: Array<Pick<LayerInfo, "name">>,
  agents: Array<Pick<AgentInfo, "name">>,
): string[] {
  const base = repo.replace(/\/$/, "");
  const images: string[] = [];
  for (const layer of layers) {
    for (const tag of tags) images.push(`${base}/layers/${layer.name}@${tag}`);
  }
  for (const agent of agents) {
    for (const tag of tags) images.push(`${base}/agents/${agent.name}@${tag}`);
  }
  return images;
}

export type PublishAllDeps = {
  listLayers?: (root: string) => Promise<LayerInfo[]>;
  listAgents?: (root: string) => Promise<AgentInfo[]>;
  publishImage?: (
    root: string,
    image: string,
  ) => Promise<PublishResult>;
};

export async function publishAll(
  root: string,
  repo: string,
  tags: string[],
  deps: PublishAllDeps = {},
): Promise<PublishResult[]> {
  const layers = await (deps.listLayers ?? listLayers)(root);
  const agents = await (deps.listAgents ?? listAgents)(root);
  const images = catalogPublishImages(repo, tags, layers, agents);
  const publish = deps.publishImage ?? publishImage;
  const results: PublishResult[] = [];
  for (const image of images) {
    results.push(await publish(root, image));
  }
  return results;
}

async function pushPathsToCache(
  client: S3Client,
  repo: string,
  storePaths: string[],
  log: PublishLogger,
): Promise<{ uploaded: number }> {
  const cacheDir = mkdtempSync(join(tmpdir(), "rig-nix-cache-"));
  await nixCopyToBinaryCache(cacheDir, storePaths, log);
  return syncBinaryCacheToS3(client, repo, cacheDir, log);
}

export async function publishLayerImage(opts: {
  root: string;
  client: S3Client;
  repo: string;
  name: string;
  tag: string;
  catalog: RepoCatalog;
  log?: PublishLogger;
  onStatus?: (status: "building" | "pushing" | "done" | "skipped", sizeBytes?: number) => void;
  nixBuild?: (installable: string) => Promise<string>;
  evalLayer?: (root: string, name: string) => Promise<NixLayer>;
  pathClosureSize?: (storePath: string) => Promise<number>;
  pushStorePaths?: (storePaths: string[]) => Promise<{ uploaded: number }>;
  readRemoteCard?: (ref: ImageRef) => Promise<ArtifactCard | null>;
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
  log(`layer ${opts.name}: evaluating`);
  const layer = await loadLayer(opts.root, opts.name);
  const substituter = cacheUrl(opts.repo);
  const ref: ImageRef = { repo: opts.repo, kind: "layer", name: opts.name, tag: opts.tag };
  const versions = versionsFor(opts.catalog, "layer", opts.name);

  let storePath = "";
  let sizeBytes = 0;
  let uploaded = 0;
  if (layer.packages.length > 0) {
    opts.onStatus?.("building");
    storePath = await build(`${opts.root}#layers-${opts.name}-root`);
    const sizeOf = opts.pathClosureSize ?? pathClosureSize;
    sizeBytes = await sizeOf(storePath);
  }

  const remote = await loadRemote(ref);
  if (samePublishedStore(remote, storePath)) {
    log(`layer ${opts.name}: unchanged (${storePath || "no storePath"})`);
    opts.onStatus?.("skipped", sizeBytes || remote?.sizeBytes || 0);
    return {
      ref,
      storePath,
      uploaded: 0,
      card: remote!,
      unchanged: true,
    };
  }

  if (layer.packages.length > 0) {
    opts.onStatus?.("pushing", sizeBytes);
    const push = opts.pushStorePaths ?? ((paths: string[]) => pushPathsToCache(opts.client, opts.repo, paths, log));
    ({ uploaded } = await push([storePath]));
    opts.onStatus?.(uploaded > 0 ? "done" : "skipped", sizeBytes);
  } else {
    opts.onStatus?.("skipped", 0);
  }

  const version: CardVersion = {
    tag: opts.tag,
    publishedAt: new Date().toISOString(),
    sizeBytes,
    pulls: 0,
  };
  const nextVersions = [version, ...versions.filter((v) => v.tag !== opts.tag)];
  const card = buildLayerCard({
    root: opts.root,
    repo: opts.repo,
    layer,
    tag: opts.tag,
    storePath: storePath || undefined,
    cacheUrl: substituter,
    sizeBytes,
    versions: nextVersions,
  });
  log(`layer ${opts.name}: writing card`);
  await writeCardObjects(opts.client, opts.root, ref, card);
  upsertCatalogEntry(opts.catalog, catalogEntryFromCard(card));
  return { ref, storePath, uploaded, card, unchanged: false };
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
      catalog,
      log,
      onStatus: apply,
      nixBuild: build,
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
  const layerNames = [...new Set(agent.stack)];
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
        catalog,
        log,
        nixBuild: build,
        onStatus: (status, sizeBytes) => apply(layerName, status, sizeBytes),
      }),
    ),
  );

  apply("root", "building");
  apply("home", "building");
  const [layerResults, storePath, materializePath] = await Promise.all([
    layerWork,
    build(`${root}#agents-${ref.name}-root`),
    build(`${root}#agents-${ref.name}`),
  ]);
  const sizeBytes = await pathClosureSize(storePath);

  const remote = await readRemoteCard(s3, ref);
  if (
    remote &&
    remote.storePath === storePath &&
    remote.materializeStorePath === materializePath
  ) {
    log(`agent ${ref.name}: unchanged (${storePath})`);
    apply("root", "skipped", sizeBytes);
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
      image: formatImageRef(ref),
      website: websiteUrl(ref),
      storePath,
      cacheUrl: substituter,
      uploaded,
      layersPublished,
    };
  }

  apply("root", "pushing", sizeBytes);
  apply("home", "pushing");
  const [rootPush, homePush] = await Promise.all([
    pushPathsToCache(s3, ref.repo, [storePath], log),
    pushPathsToCache(s3, ref.repo, [materializePath], log),
  ]);
  apply("root", rootPush.uploaded > 0 ? "done" : "skipped", sizeBytes);
  apply("home", homePush.uploaded > 0 ? "done" : "skipped");

  const layerRefs = layerResults.map((published) =>
    layerRef(ref.repo, published.ref.name, ref.tag, published.storePath),
  );
  const layersPublished = layerResults
    .filter((published) => published.uploaded > 0)
    .map((published) => published.ref.name);
  const uploaded =
    layerResults.reduce((sum, published) => sum + published.uploaded, 0) +
    rootPush.uploaded +
    homePush.uploaded;

  const versions = versionsFor(catalog, "agent", ref.name);
  const version: CardVersion = {
    tag: ref.tag,
    publishedAt: new Date().toISOString(),
    sizeBytes,
    pulls: 0,
  };
  const nextVersions = [version, ...versions.filter((v) => v.tag !== ref.tag)];
  const card = buildAgentCard({
    root,
    repo: ref.repo,
    agent,
    catalog: nixCatalog,
    tag: ref.tag,
    storePath,
    materializeStorePath: materializePath,
    cacheUrl: substituter,
    sizeBytes,
    layerRefs,
    versions: nextVersions,
  });
  log("writing card");
  await writeCardObjects(s3, root, ref, card);
  upsertCatalogEntry(catalog, catalogEntryFromCard(card));
  log("writing catalog");
  await writeRepoHome(s3, root, catalog);
  return {
    image: formatImageRef(ref),
    website: websiteUrl(ref),
    storePath,
    cacheUrl: substituter,
    uploaded,
    layersPublished,
  };
}

export function readLocalCard(path: string): ArtifactCard {
  return JSON.parse(readFileSync(path, "utf8")) as ArtifactCard;
}
