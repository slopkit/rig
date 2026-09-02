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
import { evalAgent, evalCatalog, evalLayer } from "./nix-eval.ts";
import { s3ReadText, s3Write } from "./s3-repo.ts";
import { loadS3Credentials } from "./secretspec-s3.ts";
import { s3ClientForRepo } from "./s3-repo.ts";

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

export function formatPushBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GiB`;
}

export type PublishLogger = (message: string) => void;

export function defaultPublishLog(message: string): void {
  console.error(`rig: ${message}`);
}

async function loadCatalog(client: S3Client, repo: string): Promise<RepoCatalog> {
  const raw = await s3ReadText(client, catalogKey(repo));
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

async function writeRepoHome(client: S3Client, root: string, catalog: RepoCatalog): Promise<void> {
  await s3Write(client, catalogKey(catalog.repo), JSON.stringify(catalog, null, 2), "application/json");
  await s3Write(client, repoIndexKey(catalog.repo), renderRepoHome(catalog), "text/html; charset=utf-8");
  const avatar = avatarFile(root, "repo");
  const { bucketPrefix } = (await import("./image-ref.ts")).splitS3Repo(catalog.repo);
  const key = bucketPrefix ? `${bucketPrefix}/avatar.png` : "avatar.png";
  await s3Write(client, key, avatar.bytes, avatar.type);
}

export async function publishLayerImage(opts: {
  root: string;
  client: S3Client;
  repo: string;
  name: string;
  tag: string;
  catalog: RepoCatalog;
  cacheDir: string;
  log?: PublishLogger;
}): Promise<{ ref: ImageRef; storePath: string; uploaded: number; card: ArtifactCard }> {
  const log = opts.log ?? defaultPublishLog;
  log(`layer ${opts.name}: evaluating`);
  const layer = await evalLayer(opts.root, opts.name);
  log(`layer ${opts.name}: building layers-${opts.name}-root`);
  const storePath = await nixBuild(`${opts.root}#layers-${opts.name}-root`);
  await nixCopyToBinaryCache(opts.cacheDir, [storePath], log);
  const { uploaded } = await syncBinaryCacheToS3(opts.client, opts.repo, opts.cacheDir, log);
  const substituter = cacheUrl(opts.repo);
  const sizeBytes = await pathClosureSize(storePath);
  const ref: ImageRef = { repo: opts.repo, kind: "layer", name: opts.name, tag: opts.tag };
  const versions = versionsFor(opts.catalog, "layer", opts.name);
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
    storePath,
    cacheUrl: substituter,
    sizeBytes,
    versions: nextVersions,
  });
  log(`layer ${opts.name}: writing card`);
  await writeCardObjects(opts.client, opts.root, ref, card);
  upsertCatalogEntry(opts.catalog, catalogEntryFromCard(card));
  return { ref, storePath, uploaded, card };
}

export async function publishImage(
  root: string,
  image: string,
  client?: S3Client,
  log: PublishLogger = defaultPublishLog,
): Promise<PublishResult> {
  const ref = parseImageRef(image);
  log(`push ${formatImageRef(ref)}`);
  if (!client) log("loading S3 credentials");
  const creds = client ? null : await loadS3Credentials(root);
  const s3 = client ?? s3ClientForRepo(ref.repo, creds!);
  log(`loading catalog from ${ref.repo}`);
  const catalog = await loadCatalog(s3, ref.repo);
  const layersPublished: string[] = [];
  const cacheDir = mkdtempSync(join(tmpdir(), "rig-nix-cache-"));
  const substituter = cacheUrl(ref.repo);
  let uploaded = 0;

  if (ref.kind === "layer") {
    const published = await publishLayerImage({
      root,
      client: s3,
      repo: ref.repo,
      name: ref.name,
      tag: ref.tag,
      catalog,
      cacheDir,
      log,
    });
    log("writing catalog");
    await writeRepoHome(s3, root, catalog);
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
  const layerRefs = [];
  const seenLayers = new Set<string>();
  for (const layerName of agent.stack) {
    if (seenLayers.has(layerName)) continue;
    seenLayers.add(layerName);
    const published = await publishLayerImage({
      root,
      client: s3,
      repo: ref.repo,
      name: layerName,
      tag: ref.tag,
      catalog,
      cacheDir,
      log,
    });
    layerRefs.push(layerRef(ref.repo, layerName, ref.tag, published.storePath));
    if (published.uploaded > 0) layersPublished.push(layerName);
    uploaded += published.uploaded;
  }

  log(`building agents-${ref.name}-root`);
  const storePath = await nixBuild(`${root}#agents-${ref.name}-root`);
  log(`building agents-${ref.name}`);
  const materializePath = await nixBuild(`${root}#agents-${ref.name}`);
  await nixCopyToBinaryCache(cacheDir, [storePath, materializePath], log);
  const synced = await syncBinaryCacheToS3(s3, ref.repo, cacheDir, log);
  uploaded += synced.uploaded;
  const sizeBytes = await pathClosureSize(storePath);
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
