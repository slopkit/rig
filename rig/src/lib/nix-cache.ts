import { existsSync, mkdirSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, join, relative } from "node:path";
import type { S3Client } from "bun";
import { publicObjectUrl, splitS3Repo } from "./image-ref.ts";
import { resolveNix } from "./nix-bin.ts";
import { s3Exists, s3Write } from "./s3-repo.ts";

export type CacheLogger = (message: string) => void;

export function cacheObjectPrefix(repo: string): string {
  const { bucketPrefix } = splitS3Repo(repo);
  return bucketPrefix ? `${bucketPrefix}/cache` : "cache";
}

export function cacheUrl(repo: string): string {
  return publicObjectUrl(repo, cacheObjectPrefix(repo));
}

export function nixCopyToCacheArgs(destDir: string, storePaths: string[]): string[] {
  return [
    "nix",
    "--extra-experimental-features",
    "nix-command flakes",
    "copy",
    "--to",
    `file://${destDir}`,
    ...storePaths,
  ];
}

export function nixCopyFromCacheArgs(
  substituter: string,
  destStoreRoot: string,
  storePath: string,
): string[] {
  return [
    "nix",
    "--extra-experimental-features",
    "nix-command flakes",
    "copy",
    "--option",
    "require-sigs",
    "false",
    "--from",
    substituter,
    "--to",
    `local?root=${destStoreRoot}`,
    storePath,
  ];
}

async function runNix(argv: string[]): Promise<void> {
  const nix = await resolveNix();
  const resolved = argv[0] === "nix" ? [nix, ...argv.slice(1)] : argv;
  const proc = Bun.spawn(resolved, { stdout: "pipe", stderr: "pipe" });
  const [code, stderr] = await Promise.all([
    proc.exited,
    new Response(proc.stderr).text(),
  ]);
  if (code !== 0) {
    throw new Error(`${argv.slice(0, 4).join(" ")} failed: ${stderr.trim() || `exit ${code}`}`);
  }
}

export async function nixCopyToBinaryCache(
  destDir: string,
  storePaths: string[],
  log: CacheLogger = () => {},
): Promise<void> {
  mkdirSync(destDir, { recursive: true });
  log(`nix copy → file://${destDir} (${storePaths.length} root${storePaths.length === 1 ? "" : "s"})`);
  await runNix(nixCopyToCacheArgs(destDir, storePaths));
}

/** Realize `storePath` into `destStoreRoot/nix/store/…`. Returns the realized path. */
export async function nixCopyFromBinaryCache(
  substituter: string,
  destStoreRoot: string,
  storePath: string,
  log: CacheLogger = () => {},
): Promise<string> {
  mkdirSync(destStoreRoot, { recursive: true });
  log(`nix copy ${basename(storePath)} ← ${substituter}`);
  await runNix(nixCopyFromCacheArgs(substituter, destStoreRoot, storePath));
  return join(destStoreRoot, "nix", "store", basename(storePath));
}

function walkFiles(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) out.push(...walkFiles(path));
    else out.push(path);
  }
  return out;
}

function contentTypeForCacheFile(rel: string): string {
  if (rel.endsWith(".narinfo") || rel === "nix-cache-info") return "text/plain";
  if (rel.endsWith(".nar.xz") || rel.endsWith(".nar")) return "application/x-nix-nar";
  return "application/octet-stream";
}

export async function syncBinaryCacheToS3(
  client: S3Client,
  repo: string,
  localDir: string,
  log: CacheLogger = () => {},
): Promise<{ uploaded: number; skipped: number }> {
  if (!existsSync(localDir)) {
    throw new Error(`binary cache dir missing: ${localDir}`);
  }
  const prefix = cacheObjectPrefix(repo);
  let uploaded = 0;
  let skipped = 0;
  for (const file of walkFiles(localDir)) {
    const rel = relative(localDir, file);
    const key = `${prefix}/${rel}`;
    if (await s3Exists(client, key)) {
      skipped++;
      continue;
    }
    const bytes = readFileSync(file);
    log(`cache ${rel}: uploading (${bytes.byteLength} B)`);
    await s3Write(client, key, bytes, contentTypeForCacheFile(rel));
    uploaded++;
  }
  log(`cache sync: uploaded ${uploaded}, skipped ${skipped}`);
  return { uploaded, skipped };
}
