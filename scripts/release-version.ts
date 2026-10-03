import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export type VersionBump = "major" | "minor" | "patch";

/** Package.json files that share the release version. */
export const VERSION_PACKAGE_FILES = ["package.json", "client/package.json"] as const;

export function parseSemver(raw: string): [number, number, number] {
  const m = raw.trim().match(/^(\d+)\.(\d+)\.(\d+)$/);
  if (!m) throw new Error(`not a semver: ${raw}`);
  return [Number(m[1]), Number(m[2]), Number(m[3])];
}

export function bumpSemver(raw: string, kind: VersionBump): string {
  const [major, minor, patch] = parseSemver(raw);
  if (kind === "major") return `${major + 1}.0.0`;
  if (kind === "minor") return `${major}.${minor + 1}.0`;
  return `${major}.${minor}.${patch + 1}`;
}

export function replacePackageVersion(text: string, version: string): string {
  return text.replace(/^(\s*"version"\s*:\s*")([^"]+)(")/m, `$1${version}$3`);
}

function packageVersion(text: string): string | null {
  return text.match(/^\s*"version"\s*:\s*"([^"]+)"/m)?.[1] ?? null;
}

export function currentReleaseVersion(root: string): string {
  const versionFile = join(root, "VERSION");
  if (existsSync(versionFile)) {
    const raw = readFileSync(versionFile, "utf8").trim();
    if (raw) return raw;
  }
  for (const rel of VERSION_PACKAGE_FILES) {
    const path = join(root, rel);
    if (!existsSync(path)) continue;
    const v = packageVersion(readFileSync(path, "utf8"));
    if (v) return v;
  }
  return "unknown";
}

export function writeReleaseVersion(root: string, version: string): string[] {
  const written = [join(root, "VERSION")];
  writeFileSync(join(root, "VERSION"), `${version}\n`);
  for (const rel of VERSION_PACKAGE_FILES) {
    const path = join(root, rel);
    if (!existsSync(path)) continue;
    writeFileSync(path, replacePackageVersion(readFileSync(path, "utf8"), version));
    written.push(path);
  }
  return written;
}

export function bumpReleaseVersion(root: string, kind: VersionBump): string {
  const next = bumpSemver(currentReleaseVersion(root), kind);
  writeReleaseVersion(root, next);
  return next;
}
