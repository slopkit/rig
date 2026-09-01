/**
 * Path containment helpers — reject escapes from a root directory.
 */
import { resolve, sep } from "node:path";

const SEGMENT_OK = /^[A-Za-z0-9._-]+$/;

/** Single path segment for registry/layer/tag names (no slashes or `..`). */
export function assertSafeSegment(kind: string, value: string): void {
  if (!value || value === "." || value === ".." || !SEGMENT_OK.test(value)) {
    throw new Error(
      `invalid ${kind} '${value}' — use letters, digits, . _ - only (no path separators)`,
    );
  }
}

/**
 * Join `root` with relative `parts`, ensuring the result stays under `root`.
 * Rejects absolute parts and `..` segments.
 */
export function safeJoin(root: string, ...parts: string[]): string {
  for (const p of parts) {
    if (!p) continue;
    if (p.startsWith("/") || /^[A-Za-z]:[\\/]/.test(p)) {
      throw new Error(`absolute path not allowed: ${p}`);
    }
    for (const seg of p.split(/[/\\]+/)) {
      if (seg === "..") {
        throw new Error(`path escapes root: ${parts.join("/")}`);
      }
    }
  }
  const rootResolved = resolve(root);
  const out = resolve(root, ...parts);
  if (out !== rootResolved && !out.startsWith(rootResolved + sep)) {
    throw new Error(`path escapes root: ${parts.join("/")}`);
  }
  return out;
}
