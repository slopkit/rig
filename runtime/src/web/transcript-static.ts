import { existsSync } from "node:fs";
import { join } from "node:path";

const DIST = join(import.meta.dir, "../../web-transcript/dist");

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".json": "application/json",
  ".woff2": "font/woff2",
};

export function transcriptDistDir(): string {
  return DIST;
}

export function transcriptAssetPath(urlPath: string): string | null {
  const trimmed = urlPath.replace(/^\/transcript\/?/, "");
  const rel = trimmed === "" ? "index.html" : trimmed;
  if (rel.includes("..") || rel.startsWith("/")) return null;
  const file = join(DIST, rel);
  if (!file.startsWith(DIST)) return null;
  if (!existsSync(file)) {
    if (rel.includes(".")) return null;
    const index = join(DIST, "index.html");
    return existsSync(index) ? index : null;
  }
  return file;
}

export function transcriptContentType(file: string): string {
  const dot = file.lastIndexOf(".");
  const ext = dot >= 0 ? file.slice(dot) : "";
  return TYPES[ext] ?? "application/octet-stream";
}
