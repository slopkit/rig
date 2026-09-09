import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export type VersionBump = "major" | "minor" | "patch";

export type BuildInfo = {
  version: string;
  date: string;
  sha: string;
};

/** Package.json files that share the release version. */
export const VERSION_PACKAGE_FILES = [
  "package.json",
  "rig/package.json",
  "runtime/package.json",
  "client/package.json",
] as const;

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

export function compareSemver(a: string, b: string): number {
  const left = parseSemver(a);
  const right = parseSemver(b);
  for (let i = 0; i < 3; i++) {
    if (left[i]! !== right[i]!) return left[i]! - right[i]!;
  }
  return 0;
}

export function maxSemver(versions: string[]): string {
  if (versions.length === 0) throw new Error("no versions");
  return versions.reduce((best, v) => (compareSemver(v, best) > 0 ? v : best));
}

export function replacePackageVersion(text: string, version: string): string {
  return text.replace(
    /^(\s*"version"\s*:\s*")([^"]+)(")/m,
    `$1${version}$3`,
  );
}

export function formatVersion(info: BuildInfo): string {
  return [
    `version: ${info.version}`,
    `built: ${info.date}`,
    `commit: ${info.sha}`,
  ].join("\n");
}

function packageVersion(text: string): string | null {
  const m = text.match(/^\s*"version"\s*:\s*"([^"]+)"/m);
  return m?.[1] ?? null;
}

export function currentReleaseVersion(root: string): string {
  const versionFile = join(root, "VERSION");
  if (existsSync(versionFile)) {
    const raw = readFileSync(versionFile, "utf8").trim();
    if (raw) return raw;
  }
  const found: string[] = [];
  for (const rel of VERSION_PACKAGE_FILES) {
    const path = join(root, rel);
    if (!existsSync(path)) continue;
    const v = packageVersion(readFileSync(path, "utf8"));
    if (v) found.push(v);
  }
  if (found.length === 0) return "unknown";
  return maxSemver(found);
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

function bakedReleaseVersion(): string | undefined {
  // Literal `process.env.RIG_*` so `bun build --define` can inline CI values
  // into compiled binaries. Aliasing onto `env` leaves define a no-op.
  return process.env.RIG_RELEASE_VERSION;
}

function bakedBuildDate(): string | undefined {
  return process.env.RIG_BUILD_DATE;
}

function bakedBuildSha(): string | undefined {
  return process.env.RIG_BUILD_SHA;
}

export function gitBuildMeta(
  cwd: string,
  env: NodeJS.ProcessEnv = process.env,
): { date: string; sha: string } {
  const sha =
    bakedBuildSha() ||
    env.RIG_BUILD_SHA ||
    env.CI_COMMIT_SHA ||
    git(cwd, ["rev-parse", "HEAD"]) ||
    "dirty";
  const date =
    bakedBuildDate() ||
    env.RIG_BUILD_DATE ||
    git(cwd, ["show", "-s", "--format=%cI", "HEAD"]) ||
    new Date().toISOString();
  return { date, sha };
}

function git(cwd: string, args: string[]): string | null {
  const result = Bun.spawnSync(["git", ...args], { cwd, stdout: "pipe", stderr: "pipe" });
  if (result.exitCode !== 0) return null;
  const text = result.stdout.toString().trim();
  return text.length > 0 ? text : null;
}

export function resolveBuildInfo(
  root: string,
  env: NodeJS.ProcessEnv = process.env,
): BuildInfo {
  const version =
    bakedReleaseVersion() ||
    env.RIG_RELEASE_VERSION ||
    currentReleaseVersion(root);
  const meta = gitBuildMeta(root, env);
  return { version, ...meta };
}
