/**
 * Named registry client — flake refs + locks (ADR).
 *
 * Refs: `registry/name@tag` (tag defaults to `latest`). Bare `name@tag` → registry `local`.
 *
 * Pull does **not** copy layer trees for materialize. It resolves a flake URL, runs
 * `nix flake metadata --json`, and caches `flake-ref.json` (url + locked narHash/rev).
 * Compose uses agent flakes; registry entries are flake inputs, not `layersJson` dirs.
 */
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  statSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve, sep } from "node:path";
import { $ } from "bun";
import { parse as parseToml } from "smol-toml";
import { resolveNix } from "./nix-bin.ts";
import { defaultConfigDir } from "./runtime-client.ts";
import { envFirst } from "./env.ts";
import { assertSafeSegment, safeJoin } from "./paths-safe.ts";

export type RegistryLayers = { baseUrl: string };
export type RegistryNix = { cache: string };
export type RegistryOci = { repo: string };

export type RegistryDecl = {
  nix?: RegistryNix;
  oci?: RegistryOci;
  layers?: RegistryLayers;
};

export type KitConfig = {
  registries: Record<string, RegistryDecl>;
  /**
   * Ordered fallback repos for bare `name@tag` image pulls (`s3://` or `https://`).
   * Loaded from the user-global config (`$XDG_CONFIG_HOME/rig/config.toml`), not project rig.toml.
   */
  repositories: string[];
};

export type LayerRef = {
  registry: string;
  name: string;
  tag: string;
};

export type FlakeLockInfo = {
  lastModified?: number;
  narHash?: string;
  rev?: string;
  dirtyRev?: string;
  path?: string;
  url?: string;
};

/** Cached / published registry record — flake URL + lock, not a source tree. */
export type FlakeRefRecord = {
  kind: "flake";
  url: string;
  locked: FlakeLockInfo;
  registry: string;
  name: string;
  tag: string;
  resolvedAt: string;
};

export const FLAKE_REF_FILE = "flake-ref.json";

export function defaultCacheDir(): string {
  const xdg = process.env.XDG_CACHE_HOME;
  const base = xdg && xdg.length > 0 ? xdg : join(homedir(), ".cache");
  return join(base, "rig", "layers");
}

export function parseLayerRef(ref: string): LayerRef {
  const at = ref.lastIndexOf("@");
  let body = ref;
  let tag = "latest";
  if (at > 0) {
    body = ref.slice(0, at);
    tag = ref.slice(at + 1) || "latest";
  }
  const slash = body.indexOf("/");
  let registry: string;
  let name: string;
  if (slash === -1) {
    registry = "local";
    name = body;
  } else {
    registry = body.slice(0, slash);
    name = body.slice(slash + 1);
  }
  assertSafeSegment("registry", registry);
  assertSafeSegment("layer name", name);
  assertSafeSegment("tag", tag);
  return { registry, name, tag };
}

/** User-global rig config (`$RIG_USER_CONFIG` / `$KIT_USER_CONFIG` or `$RIG_CONFIG_DIR/config.toml`). */
export function userConfigPath(): string {
  const override = envFirst("RIG_USER_CONFIG", "KIT_USER_CONFIG");
  if (override) return override;
  return join(defaultConfigDir(), "config.toml");
}

/** Read the user-global config without applying project-local rig.toml rules. */
export function readUserConfig(path = userConfigPath()): string {
  return existsSync(path) ? readFileSync(path, "utf8") : "";
}

/** Ordered `repositories` from the user-global config. Missing file → public default. */
export const DEFAULT_IMAGE_REPOSITORY = "https://repo.slopkit.dev";

export function loadUserRepositories(): string[] {
  const path = userConfigPath();
  if (!existsSync(path)) return [DEFAULT_IMAGE_REPOSITORY];
  const list = parseRepositoryList(readFileSync(path, "utf8"));
  return list.length > 0 ? list : [DEFAULT_IMAGE_REPOSITORY];
}

/** Project rig.toml. Missing or empty file → empty registries; still merges user repositories. */
export function loadKitConfig(path: string): KitConfig {
  if (!existsSync(path)) {
    return { registries: {}, repositories: loadUserRepositories() };
  }
  const text = readFileSync(path, "utf8");
  const cfg = parseKitToml(text);
  const baseDir = dirname(path);
  for (const reg of Object.values(cfg.registries)) {
    const url = reg.layers?.baseUrl;
    if (!url || /^https?:\/\//i.test(url)) continue;
    if (url.startsWith("/") || /^[A-Za-z]:[\\/]/.test(url)) continue;
    reg.layers!.baseUrl = join(baseDir, url);
  }
  cfg.repositories = loadUserRepositories();
  return cfg;
}

export function parseKitToml(text: string): KitConfig {
  const parsed = parseToml(text) as { registries?: Record<string, RegistryDecl> };
  return {
    registries: parsed.registries ?? {},
    repositories: [],
  };
}

/** Top-level `repositories = [ "s3://…", "https://…" ]` (multiline or inline). */
export function parseRepositoryList(text: string): string[] {
  const out: string[] = [];
  const block = text.match(/^\s*repositories\s*=\s*\[([\s\S]*?)\]/m);
  if (!block) return out;
  for (const raw of block[1].split(",")) {
    const item = unquote(raw.replace(/#.*$/, "").trim());
    if (item) out.push(item.replace(/\/$/, ""));
  }
  return out;
}

function unquote(v: string): string {
  if (
    (v.startsWith('"') && v.endsWith('"')) ||
    (v.startsWith("'") && v.endsWith("'"))
  ) {
    return v.slice(1, -1);
  }
  return v;
}

/** Run `nix flake metadata --json` and extract lock fields. */
export async function flakeMetadata(url: string, cwd?: string): Promise<FlakeLockInfo> {
  const nix = await resolveNix();
  const result = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes flake metadata --json ${url}`.cwd(cwd).quiet().nothrow();
  if (result.exitCode !== 0) {
    const stderr = result.stderr.toString().trim();
    const stdout = result.stdout.toString().trim();
    throw new Error(
      `nix flake metadata failed for ${url}: ${stderr || stdout || `exit ${result.exitCode}`}`,
    );
  }
  const meta = JSON.parse(result.stdout.toString()) as {
    url?: string;
    path?: string;
    lastModified?: number;
    locked?: {
      lastModified?: number;
      narHash?: string;
      rev?: string;
      dirtyRev?: string;
      path?: string;
      url?: string;
    };
    locks?: { nodes?: { root?: { locked?: FlakeLockInfo } } };
  };
  const locked = meta.locked ?? meta.locks?.nodes?.root?.locked ?? {};
  return {
    lastModified: locked.lastModified ?? meta.lastModified,
    narHash: locked.narHash,
    rev: locked.rev,
    dirtyRev: locked.dirtyRev,
    path: locked.path ?? meta.path,
    url: locked.url ?? meta.url ?? url,
  };
}

async function writeFlakeRef(destDir: string, record: FlakeRefRecord): Promise<string> {
  mkdirSync(destDir, { recursive: true });
  const path = join(destDir, FLAKE_REF_FILE);
  await Bun.write(path, `${JSON.stringify(record, null, 2)}\n`);
  return destDir;
}

export async function readFlakeRef(dir: string): Promise<FlakeRefRecord | null> {
  const path = join(dir, FLAKE_REF_FILE);
  const file = Bun.file(path);
  if (!(await file.exists())) return null;
  return JSON.parse(await file.text()) as FlakeRefRecord;
}

/**
 * Resolve `registry/name@tag` into the cache as `flake-ref.json`.
 * Returns the cache directory containing the ref (not a copied layer tree).
 */
export async function pullLayer(
  ref: string,
  cfg: KitConfig,
  cacheDir: string,
): Promise<string> {
  const parsed = parseLayerRef(ref);
  const reg = cfg.registries[parsed.registry];
  if (!reg) {
    throw new Error(`unknown registry '${parsed.registry}'`);
  }
  const baseUrl = reg.layers?.baseUrl;
  if (!baseUrl) {
    throw new Error(
      `registry '${parsed.registry}' has no layers.baseUrl (nix/oci pull not implemented in this slice)`,
    );
  }

  const dest = safeJoin(cacheDir, parsed.registry, parsed.name, parsed.tag);
  if (existsSync(dest)) {
    rmSync(dest, { recursive: true, force: true });
  }

  let flakeUrl: string;

  if (baseUrl.startsWith("http://") || baseUrl.startsWith("https://")) {
    flakeUrl = await pullHttpFlakeRef(baseUrl, parsed.name, parsed.tag);
  } else {
    flakeUrl = resolveLocalFlakeUrl(baseUrl, parsed.name, parsed.tag);
  }

  const locked = await flakeMetadata(flakeUrl);
  await writeFlakeRef(dest, {
    kind: "flake",
    url: flakeUrl,
    locked,
    registry: parsed.registry,
    name: parsed.name,
    tag: parsed.tag,
    resolvedAt: new Date().toISOString(),
  });
  return dest;
}

function resolveLocalFlakeUrl(baseUrl: string, name: string, tag: string): string {
  // Published tag dir: {base}/{name}/{tag}/flake-ref.json or flake.nix
  const tagged = join(baseUrl, name, tag);
  const taggedRef = join(tagged, FLAKE_REF_FILE);
  if (existsSync(taggedRef)) {
    const rec = JSON.parse(readFileSync(taggedRef, "utf8")) as FlakeRefRecord;
    if (rec.url) return rec.url;
  }
  if (existsSync(join(tagged, "flake.nix"))) {
    return `path:${resolve(tagged)}`;
  }

  // Live layer flake: {base}/{name}/flake.nix (monorepo ./layers/<name>)
  const live = join(baseUrl, name);
  if (existsSync(join(live, "flake.nix"))) {
    return `path:${resolve(live)}`;
  }

  const liveRef = join(live, FLAKE_REF_FILE);
  if (existsSync(liveRef)) {
    const rec = JSON.parse(readFileSync(liveRef, "utf8")) as FlakeRefRecord;
    if (rec.url) return rec.url;
  }

  throw new Error(
    `layer '${name}' not found as a flake under ${baseUrl} (need flake.nix or ${FLAKE_REF_FILE})`,
  );
}

/**
 * Publish a layer **flake** to a filesystem registry as flake-ref.json (+ optional flake copy).
 * HTTP(S) push is not supported in this slice.
 */
export async function pushLayer(
  sourceDir: string,
  ref: string,
  cfg: KitConfig,
): Promise<string> {
  const parsed = parseLayerRef(ref);
  const reg = cfg.registries[parsed.registry];
  if (!reg) {
    throw new Error(`unknown registry '${parsed.registry}'`);
  }
  const baseUrl = reg.layers?.baseUrl;
  if (!baseUrl) {
    throw new Error(`registry '${parsed.registry}' has no layers.baseUrl`);
  }
  if (baseUrl.startsWith("http://") || baseUrl.startsWith("https://")) {
    throw new Error(
      `push to http(s) registry '${parsed.registry}' is not implemented — use a filesystem layers.baseUrl`,
    );
  }
  if (!existsSync(sourceDir) || !statSync(sourceDir).isDirectory()) {
    throw new Error(`layer source not found: ${sourceDir}`);
  }
  if (!existsSync(join(sourceDir, "flake.nix"))) {
    throw new Error(
      `refusing to push: ${sourceDir} is not a flake (missing flake.nix) — layers are flakes`,
    );
  }

  const dest = safeJoin(baseUrl, parsed.name, parsed.tag);
  const srcResolved = resolve(sourceDir);
  const destResolved = resolve(dest);
  if (srcResolved === destResolved) {
    throw new Error(
      `refusing to push: source and destination are the same path (${srcResolved})`,
    );
  }
  if (
    destResolved.startsWith(srcResolved + sep) ||
    srcResolved.startsWith(destResolved + sep)
  ) {
    throw new Error(
      `refusing to push: source and destination overlap (${srcResolved} vs ${destResolved})`,
    );
  }

  if (existsSync(dest)) {
    rmSync(dest, { recursive: true, force: true });
  }
  // Self-contained registry entry: copy the flake tree, then lock that path.
  cpSync(srcResolved, dest, { recursive: true });
  const flakeUrl = `path:${destResolved}`;
  const locked = await flakeMetadata(flakeUrl);
  await writeFlakeRef(dest, {
    kind: "flake",
    url: flakeUrl,
    locked,
    registry: parsed.registry,
    name: parsed.name,
    tag: parsed.tag,
    resolvedAt: new Date().toISOString(),
  });
  return dest;
}

async function pullHttpFlakeRef(
  baseUrl: string,
  name: string,
  tag: string,
): Promise<string> {
  assertSafeSegment("layer name", name);
  assertSafeSegment("tag", tag);
  const root = baseUrl.replace(/\/$/, "");
  const url = `${root}/${name}/${tag}/${FLAKE_REF_FILE}`;
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(
      `failed to fetch ${url}: ${res.status} (registries serve ${FLAKE_REF_FILE}, not file manifests)`,
    );
  }
  const rec = (await res.json()) as FlakeRefRecord;
  if (rec.kind !== "flake" || !rec.url) {
    throw new Error(`invalid ${FLAKE_REF_FILE} at ${url}`);
  }
  return rec.url;
}

export function findKitConfig(cwd: string): string | null {
  const fromEnv = envFirst("RIG_CONFIG", "KIT_CONFIG");
  if (fromEnv && existsSync(fromEnv)) return fromEnv;
  let dir = cwd;
  for (let i = 0; i < 12; i++) {
    for (const name of ["rig.toml", "kit.toml"]) {
      const candidate = join(dir, name);
      if (existsSync(candidate)) return candidate;
    }
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return null;
}
