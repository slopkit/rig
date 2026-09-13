import { existsSync, readFileSync } from "node:fs";
import { basename, join } from "node:path";

export type NarinfoEntry = {
  hash: string;
  fileSize: number;
  references: string[];
  storePath?: string;
};

export function storePathHash(storePath: string): string {
  return basename(storePath).slice(0, 32);
}

export function parseNarinfo(text: string): NarinfoEntry {
  const storePath = /^StorePath:\s*(.+)$/m.exec(text)?.[1]?.trim();
  const fileSize = Number(/^FileSize:\s*(\d+)$/m.exec(text)?.[1] ?? 0);
  const refsLine = /^References:\s*(.*)$/m.exec(text)?.[1] ?? "";
  const references = refsLine
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .map((ref) => ref.slice(0, 32));
  return {
    hash: storePath ? storePathHash(storePath) : "",
    fileSize: Number.isFinite(fileSize) ? fileSize : 0,
    references,
    storePath,
  };
}

function visitLocal(
  cacheDir: string,
  hash: string,
  seen: Set<string>,
  out: NarinfoEntry[],
): void {
  if (seen.has(hash)) return;
  seen.add(hash);
  const path = join(cacheDir, `${hash}.narinfo`);
  if (!existsSync(path)) return;
  const entry = parseNarinfo(readFileSync(path, "utf8"));
  if (!entry.hash) entry.hash = hash;
  out.push(entry);
  for (const ref of entry.references) visitLocal(cacheDir, ref, seen, out);
}

/** Unique narinfo closure from a local `file://` binary cache. */
export function walkLocalClosure(cacheDir: string, storePath: string): NarinfoEntry[] {
  const out: NarinfoEntry[] = [];
  visitLocal(cacheDir, storePathHash(storePath), new Set(), out);
  return out;
}

export function closureFileSize(entries: NarinfoEntry[]): number {
  return entries.reduce((n, entry) => n + entry.fileSize, 0);
}

export function localClosureFileSize(cacheDir: string, storePath: string): number {
  return closureFileSize(walkLocalClosure(cacheDir, storePath));
}

/** First unit that needs a NAR keeps its FileSize; later units skip it. */
export function assignIncremental(
  units: { name: string; entries: NarinfoEntry[] }[],
): { name: string; sizeBytes: number }[] {
  const seen = new Set<string>();
  return units.map((unit) => {
    let sizeBytes = 0;
    for (const entry of unit.entries) {
      if (seen.has(entry.hash)) continue;
      seen.add(entry.hash);
      sizeBytes += entry.fileSize;
    }
    return { name: unit.name, sizeBytes };
  });
}

export type CardPullUnit = { name: string; storePath: string };

export type CardPullSizes = {
  /** Unique compressed FileSize of every unit (layers, then root, then home). */
  sizeBytes: number;
  /** Unique FileSize of home NARs not already in earlier units. */
  homeSizeBytes: number;
  sizeByName: Map<string, number>;
};

/**
 * Incremental FileSize per unit from a local `file://` cache.
 * Agent cards walk layers → root → home so `sizeBytes` is unique(root∪home)
 * when layer store paths sit in the root closure.
 */
export function cardPullSizes(
  cacheDir: string,
  units: CardPullUnit[],
  walk: (dir: string, storePath: string) => NarinfoEntry[] = walkLocalClosure,
): CardPullSizes {
  const incremental = assignIncremental(
    units.map((unit) => ({ name: unit.name, entries: walk(cacheDir, unit.storePath) })),
  );
  const sizeByName = new Map(incremental.map((unit) => [unit.name, unit.sizeBytes]));
  return {
    sizeBytes: incremental.reduce((sum, unit) => sum + unit.sizeBytes, 0),
    homeSizeBytes: sizeByName.get("home") ?? 0,
    sizeByName,
  };
}

function realizedPath(destStoreRoot: string, entry: NarinfoEntry): string {
  const name = entry.storePath ? basename(entry.storePath) : entry.hash;
  return join(destStoreRoot, "nix", "store", name);
}

export function remainingPullBytes(
  entries: NarinfoEntry[],
  destStoreRoot: string,
  exists: (path: string) => boolean = existsSync,
): number {
  let n = 0;
  for (const entry of entries) {
    if (exists(realizedPath(destStoreRoot, entry))) continue;
    n += entry.fileSize;
  }
  return n;
}

/** Incremental remaining download per unit, excluding dest-store hits. */
export function remainingIncremental(
  units: { name: string; entries: NarinfoEntry[] }[],
  destStoreRoot: string,
  exists: (path: string) => boolean = existsSync,
): { name: string; sizeBytes: number }[] {
  const seen = new Set<string>();
  return units.map((unit) => {
    const fresh: NarinfoEntry[] = [];
    for (const entry of unit.entries) {
      if (seen.has(entry.hash)) continue;
      seen.add(entry.hash);
      fresh.push(entry);
    }
    return { name: unit.name, sizeBytes: remainingPullBytes(fresh, destStoreRoot, exists) };
  });
}

export type NarinfoGetter = (url: string) => Promise<string | null>;

async function defaultGet(url: string): Promise<string | null> {
  try {
    const res = await fetch(url);
    if (!res.ok) return null;
    return await res.text();
  } catch {
    return null;
  }
}

export async function walkRemoteClosure(
  cacheUrl: string,
  storePath: string,
  get: NarinfoGetter = defaultGet,
): Promise<NarinfoEntry[]> {
  const base = cacheUrl.replace(/\/$/, "");
  const out: NarinfoEntry[] = [];
  const seen = new Set<string>();
  const visit = async (hash: string): Promise<void> => {
    if (seen.has(hash)) return;
    seen.add(hash);
    const text = await get(`${base}/${hash}.narinfo`);
    if (!text) return;
    const entry = parseNarinfo(text);
    if (!entry.hash) entry.hash = hash;
    out.push(entry);
    await Promise.all(entry.references.map((ref) => visit(ref)));
  };
  await visit(storePathHash(storePath));
  return out;
}
