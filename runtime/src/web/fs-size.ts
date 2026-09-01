import { lstatSync, readdirSync } from "node:fs";
import { join } from "node:path";

/** Apparent file size of a tree. Skips symlinks so nix store links are not followed. */
export function directorySizeBytes(dir: string): number | null {
  let total = 0;
  const walk = (path: string): void => {
    let stats;
    try {
      stats = lstatSync(path);
    } catch {
      return;
    }
    if (stats.isSymbolicLink()) return;
    if (stats.isFile()) {
      total += stats.size;
      return;
    }
    if (!stats.isDirectory()) return;
    for (const name of readdirSync(path)) walk(join(path, name));
  };
  walk(dir);
  try {
    lstatSync(dir);
  } catch {
    return null;
  }
  return total;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}
