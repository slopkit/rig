import { existsSync, readFileSync } from "node:fs";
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
import { dumpNar, nixBuild, pathClosureSize } from "./nix-nar.ts";
import { evalAgent, evalCatalog, evalLayer } from "./nix-eval.ts";
import { narObjectKey, s3Exists, s3ReadText, s3Write } from "./s3-repo.ts";
import { sha256Nar } from "./nar-cache.ts";
import { loadS3Credentials } from "./secretspec-s3.ts";
import { s3ClientForRepo } from "./s3-repo.ts";

export type PublishResult = {
  /** Kit image identity (`https://host/agents/name@tag` or `s3://…/agents/name@tag`). */
  image: string;
  /** Browser URL for the card. Equal to `image` when the repo is https. */
  website: string;
  narHash: string;
  uploadedNar: boolean;
  layersPublished: string[];
};

export function formatPublishLine(result: PublishResult): string {
  const dest = result.website === result.image
    ? result.website
    : `${result.website} image=${result.image}`;
  return `published ${dest} narHash=${result.narHash} nar=${result.uploadedNar ? "uploaded" : "deduped"} layers=${result.layersPublished.join(",") || "(none new)"}`;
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

async function putNarOnce(
  client: S3Client,
  repo: string,
  bytes: Uint8Array,
  log: PublishLogger,
  label: string,
): Promise<{ narHash: string; uploaded: boolean }> {
  const size = formatPushBytes(bytes.byteLength);
  log(`hashing ${label} (${size})`);
  const narHash = sha256Nar(bytes);
  const key = narObjectKey(repo, narHash);
  if (await s3Exists(client, key)) {
    log(`${label}: already published (${size})`);
    return { narHash, uploaded: false };
  }
  log(`${label}: uploading ${size}`);
  await s3Write(client, key, bytes, "application/x-nix-nar");
  log(`${label}: uploaded`);
  return { narHash, uploaded: true };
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
  log?: PublishLogger;
}): Promise<{ ref: ImageRef; narHash: string; uploadedNar: boolean; card: ArtifactCard }> {
  const log = opts.log ?? defaultPublishLog;
  log(`layer ${opts.name}: evaluating`);
  const layer = await evalLayer(opts.root, opts.name);
  const source = existsSync(join(opts.root, "layers", opts.name))
    ? join(opts.root, "layers", opts.name)
    : layer.dir;
  log(`layer ${opts.name}: dumping NAR`);
  const bytes = await dumpNar(source);
  const { narHash, uploaded } = await putNarOnce(
    opts.client,
    opts.repo,
    bytes,
    log,
    `layer ${opts.name}`,
  );
  const ref: ImageRef = { repo: opts.repo, kind: "layer", name: opts.name, tag: opts.tag };
  const versions = versionsFor(opts.catalog, "layer", opts.name);
  const version: CardVersion = {
    tag: opts.tag,
    publishedAt: new Date().toISOString(),
    sizeBytes: bytes.byteLength,
    pulls: 0,
  };
  const nextVersions = [version, ...versions.filter((v) => v.tag !== opts.tag)];
  const card = buildLayerCard({
    root: opts.root,
    repo: opts.repo,
    layer,
    tag: opts.tag,
    narHash,
    sizeBytes: bytes.byteLength,
    versions: nextVersions,
  });
  log(`layer ${opts.name}: writing card`);
  await writeCardObjects(opts.client, opts.root, ref, card);
  upsertCatalogEntry(opts.catalog, catalogEntryFromCard(card));
  return { ref, narHash, uploadedNar: uploaded, card };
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

  if (ref.kind === "layer") {
    const published = await publishLayerImage({
      root,
      client: s3,
      repo: ref.repo,
      name: ref.name,
      tag: ref.tag,
      catalog,
      log,
    });
    log("writing catalog");
    await writeRepoHome(s3, root, catalog);
    return {
      image: formatImageRef(published.ref),
      website: websiteUrl(published.ref),
      narHash: published.narHash,
      uploadedNar: published.uploadedNar,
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
      log,
    });
    layerRefs.push(layerRef(ref.repo, layerName, ref.tag, published.narHash));
    if (published.uploadedNar) layersPublished.push(layerName);
  }

  log(`building agents-${ref.name}-root`);
  const storePath = await nixBuild(`${root}#agents-${ref.name}-root`);
  log("dumping session root NAR");
  const bytes = await dumpNar(storePath);
  const { narHash, uploaded } = await putNarOnce(s3, ref.repo, bytes, log, "session root");
  log(`building agents-${ref.name}`);
  const materializePath = await nixBuild(`${root}#agents-${ref.name}`);
  log("dumping materialize NAR");
  const materializeBytes = await dumpNar(materializePath);
  const materialize = await putNarOnce(s3, ref.repo, materializeBytes, log, "materialize");
  const sizeBytes = (await pathClosureSize(storePath)) || bytes.byteLength;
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
    narHash,
    materializeNarHash: materialize.narHash,
    storePath,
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
    narHash,
    uploadedNar: uploaded,
    layersPublished,
  };
}

export function readLocalCard(path: string): ArtifactCard {
  return JSON.parse(readFileSync(path, "utf8")) as ArtifactCard;
}
