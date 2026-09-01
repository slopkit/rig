/**
 * Content-addressed NAR cache. Identical layer versions (same narHash) are
 * stored once and reused across agents.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

export function defaultNarCacheDir(): string {
  const xdg = process.env.XDG_CACHE_HOME;
  const base = xdg && xdg.length > 0 ? xdg : join(homedir(), ".cache");
  return join(base, "kit", "nars");
}

export function sha256Nar(bytes: Uint8Array): string {
  return `sha256-${createHash("sha256").update(bytes).digest("base64")}`;
}

export function narHashToFileStem(narHash: string): string {
  const trimmed = narHash.trim();
  const payload = trimmed.startsWith("sha256-") ? trimmed.slice(7) : trimmed;
  const bytes = Buffer.from(payload, "base64");
  if (bytes.length < 16) throw new Error(`invalid narHash '${narHash}'`);
  return bytes.toString("hex");
}

export function narCachePath(cacheDir: string, narHash: string): string {
  return join(cacheDir, `${narHashToFileStem(narHash)}.nar`);
}

export function hasNar(cacheDir: string, narHash: string): boolean {
  return existsSync(narCachePath(cacheDir, narHash));
}

export function putNar(cacheDir: string, bytes: Uint8Array, expectedHash?: string): string {
  const hash = sha256Nar(bytes);
  if (expectedHash && expectedHash !== hash) {
    throw new Error(`NAR hash mismatch: expected ${expectedHash}, got ${hash}`);
  }
  mkdirSync(cacheDir, { recursive: true });
  const dest = narCachePath(cacheDir, hash);
  if (!existsSync(dest)) writeFileSync(dest, bytes);
  return hash;
}

/** Unique layer refs by narHash (first occurrence wins). */
export function dedupeByNarHash<T extends { narHash: string }>(items: T[]): T[] {
  const seen = new Set<string>();
  const out: T[] = [];
  for (const item of items) {
    if (seen.has(item.narHash)) continue;
    seen.add(item.narHash);
    out.push(item);
  }
  return out;
}
