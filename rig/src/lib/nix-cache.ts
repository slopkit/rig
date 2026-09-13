import { existsSync, mkdirSync, readdirSync, readFileSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { basename, join, relative } from "node:path";
import type { S3Client } from "bun";
import { publicObjectUrl, splitS3Repo } from "./image-ref.ts";
import { resolveNix, isNixPortableBinary } from "./nix-bin.ts";
import { createNixCopyProgress, type CopyProgress } from "./nix-copy-progress.ts";
import { s3Exists, s3Write } from "./s3-repo.ts";

export type CacheLogger = (message: string) => void;

export function cacheObjectPrefix(repo: string): string {
  const { bucketPrefix } = splitS3Repo(repo);
  return bucketPrefix ? `${bucketPrefix}/cache` : "cache";
}

export function cacheUrl(repo: string): string {
  return publicObjectUrl(repo, cacheObjectPrefix(repo));
}

/** Local file:// binary cache. Incremental `nix copy` dest across publishes. */
export function defaultNixCacheDir(env: NodeJS.ProcessEnv = process.env): string {
  if (env.RIG_NIX_CACHE_DIR && env.RIG_NIX_CACHE_DIR.length > 0) {
    return env.RIG_NIX_CACHE_DIR;
  }
  const xdg = env.XDG_CACHE_HOME;
  const base = xdg && xdg.length > 0 ? xdg : join(homedir(), ".cache");
  return join(base, "rig", "nix-cache");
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
  storePath: string | string[],
): string[] {
  const paths = Array.isArray(storePath) ? storePath : [storePath];
  return [
    "nix",
    "--extra-experimental-features",
    "nix-command flakes",
    "--log-format",
    "internal-json",
    "-v",
    "copy",
    "--option",
    "require-sigs",
    "false",
    "--from",
    substituter,
    "--to",
    `local?root=${destStoreRoot}`,
    ...paths,
  ];
}

/** nix-portable races on ~/.nix-portable/tmpbin if two copies run at once. */
let nixChain: Promise<void> = Promise.resolve();

function withNixLock<T>(fn: () => Promise<T>): Promise<T> {
  const run = nixChain.then(fn, fn);
  nixChain = run.then(
    () => undefined,
    () => undefined,
  );
  return run;
}

async function runNix(
  argv: string[],
  onProgress?: (progress: CopyProgress) => void,
): Promise<void> {
  const nix = await resolveNix();
  const go = () => runNixUnlocked(argv, onProgress, nix);
  if (isNixPortableBinary(nix)) return withNixLock(go);
  return go();
}

async function runNixUnlocked(
  argv: string[],
  onProgress?: (progress: CopyProgress) => void,
  nixBin?: string,
): Promise<void> {
  const nix = nixBin ?? (await resolveNix());
  const resolved = argv[0] === "nix" ? [nix, ...argv.slice(1)] : argv;
  const proc = Bun.spawn(resolved, { stdout: "pipe", stderr: "pipe" });
  const tracker = createNixCopyProgress();
  const errLines: string[] = [];
  let lastEmit = 0;
  let last: CopyProgress | undefined;
  const emit = (snap: CopyProgress, force = false) => {
    const now = Date.now();
    if (
      !force &&
      last &&
      last.doneBytes === snap.doneBytes &&
      last.expectedBytes === snap.expectedBytes
    ) {
      return;
    }
    if (!force && now - lastEmit < 50) return;
    lastEmit = now;
    last = snap;
    onProgress?.(snap);
  };

  const decoder = new TextDecoder();
  let carry = "";
  for await (const chunk of proc.stderr) {
    carry += typeof chunk === "string" ? chunk : decoder.decode(chunk);
    const lines = carry.split("\n");
    carry = lines.pop() ?? "";
    for (const line of lines) {
      if (!line.startsWith("@nix ")) errLines.push(line);
      const snap = tracker.push(line);
      if (snap) emit(snap);
    }
  }
  if (carry) {
    if (!carry.startsWith("@nix ")) errLines.push(carry);
    const snap = tracker.push(carry);
    if (snap) emit(snap, true);
  } else if (last) {
    emit(last, true);
  }

  const code = await proc.exited;
  if (code !== 0) {
    const stderr = errLines.join("\n").trim();
    throw new Error(`${argv.slice(0, 4).join(" ")} failed: ${stderr || `exit ${code}`}`);
  }
}

export type NixCopyToCacheDeps = {
  run?: (argv: string[]) => Promise<void>;
};

function storePathHash(storePath: string): string {
  return basename(storePath).slice(0, 32);
}

function fileCacheHasStorePath(cacheDir: string, storePath: string): boolean {
  return fileCacheHasHash(cacheDir, storePathHash(storePath), new Set());
}

function fileCacheHasHash(
  cacheDir: string,
  hash: string,
  seen: Set<string>,
): boolean {
  if (seen.has(hash)) return true;
  seen.add(hash);
  const narinfoPath = join(cacheDir, `${hash}.narinfo`);
  if (!existsSync(narinfoPath)) return false;
  const text = readFileSync(narinfoPath, "utf8");
  const url = /^URL:\s*(.+)$/m.exec(text);
  if (url && !existsSync(join(cacheDir, url[1].trim()))) return false;
  const refs = /^References:\s*(.*)$/m.exec(text);
  if (!refs) return true;
  for (const ref of refs[1].trim().split(/\s+/).filter(Boolean)) {
    if (!fileCacheHasHash(cacheDir, ref, seen)) return false;
  }
  return true;
}

let copyLock: Promise<void> = Promise.resolve();

async function withCopyLock<T>(fn: () => Promise<T>): Promise<T> {
  const prev = copyLock;
  let release!: () => void;
  copyLock = new Promise<void>((resolve) => {
    release = resolve;
  });
  await prev;
  try {
    return await fn();
  } finally {
    release();
  }
}

export async function nixCopyToBinaryCache(
  destDir: string,
  storePaths: string[],
  log: CacheLogger = () => {},
  deps: NixCopyToCacheDeps = {},
): Promise<void> {
  return withCopyLock(async () => {
    mkdirSync(destDir, { recursive: true });
    if (storePaths.every((path) => fileCacheHasStorePath(destDir, path))) {
      log(
        `nix copy skipped (${storePaths.length} already in ${destDir})`,
      );
      return;
    }
    log(`nix copy → file://${destDir} (${storePaths.length} root${storePaths.length === 1 ? "" : "s"})`);
    const run = deps.run ?? runNix;
    await run(nixCopyToCacheArgs(destDir, storePaths));
  });
}

export type NixCopyFromCacheDeps = {
  run?: (argv: string[], onProgress?: (progress: CopyProgress) => void) => Promise<void>;
  exists?: (path: string) => boolean;
  onProgress?: (progress: CopyProgress) => void;
};

/**
 * Realize `storePath` into `destStoreRoot/nix/store/…`. Returns the realized path.
 * Skips `nix copy` when the path is already present — a no-op copy still takes
 * seconds talking to the remote substituter.
 */
export async function nixCopyFromBinaryCache(
  substituter: string,
  destStoreRoot: string,
  storePath: string | string[],
  log: CacheLogger = () => {},
  deps: NixCopyFromCacheDeps = {},
): Promise<string> {
  mkdirSync(destStoreRoot, { recursive: true });
  const paths = Array.isArray(storePath) ? storePath : [storePath];
  const realizedOf = (path: string) =>
    join(destStoreRoot, "nix", "store", basename(path));
  const exists = deps.exists ?? ((path: string) => existsSync(path));
  const missing = paths.filter((path) => !exists(realizedOf(path)));
  const first = realizedOf(paths[0]!);
  if (missing.length === 0) {
    log(
      `nix copy skipped (${paths.map((path) => basename(path)).join(", ")} already in ${destStoreRoot})`,
    );
    return first;
  }
  log(
    `nix copy ${missing.map((path) => basename(path)).join(", ")} ← ${substituter}`,
  );
  const run = deps.run ?? runNix;
  await run(nixCopyFromCacheArgs(substituter, destStoreRoot, missing), deps.onProgress);
  return first;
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
