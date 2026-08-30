/**
 * Named registry client + layer pull cache.
 *
 * Refs: `registry/name@tag` (tag defaults to `latest`). Bare `name@tag` uses registry `local`.
 * Local/file registries use `registries.<name>.layers.baseUrl` as a directory of layer folders.
 */
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve, sep } from "node:path";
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
};

export type LayerRef = {
  registry: string;
  name: string;
  tag: string;
};

export function defaultCacheDir(): string {
  const xdg = process.env.XDG_CACHE_HOME;
  const base = xdg && xdg.length > 0 ? xdg : join(homedir(), ".cache");
  return join(base, "kit", "layers");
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

/** Minimal TOML subset for kit.toml registries.*.{nix,oci,layers}.* */
export function loadKitConfig(path: string): KitConfig {
  if (!existsSync(path)) {
    throw new Error(`kit config not found: ${path}`);
  }
  const text = readFileSync(path, "utf8");
  const cfg = parseKitToml(text);
  const baseDir = dirname(path);
  for (const reg of Object.values(cfg.registries)) {
    const url = reg.layers?.baseUrl;
    if (!url || /^https?:\/\//i.test(url)) continue;
    // Absolute filesystem paths stay as-is; resolve relatives against kit.toml.
    if (url.startsWith("/") || /^[A-Za-z]:[\\/]/.test(url)) continue;
    reg.layers!.baseUrl = join(baseDir, url);
  }
  return cfg;
}

export function parseKitToml(text: string): KitConfig {
  const registries: Record<string, RegistryDecl> = {};
  let section: string[] = [];

  for (const raw of text.split(/\r?\n/)) {
    const line = raw.replace(/#.*$/, "").trim();
    if (!line) continue;

    const header = line.match(/^\[([^\]]+)\]$/);
    if (header) {
      section = header[1].split(".").map((s) => s.trim());
      ensureSection(registries, section);
      continue;
    }

    const kv = line.match(/^([A-Za-z0-9_-]+)\s*=\s*(.*)$/);
    if (!kv || section.length === 0) continue;
    const key = kv[1];
    const value = unquote(kv[2].trim());
    applyKv(registries, section, key, value);
  }

  return { registries };
}

function ensureSection(registries: Record<string, RegistryDecl>, section: string[]): void {
  if (section[0] !== "registries" || !section[1]) return;
  const name = section[1];
  registries[name] ??= {};
}

function applyKv(
  registries: Record<string, RegistryDecl>,
  section: string[],
  key: string,
  value: string,
): void {
  if (section[0] !== "registries" || !section[1]) return;
  const name = section[1];
  const reg = (registries[name] ??= {});
  const kind = section[2];
  if (kind === "layers" && key === "baseUrl") {
    reg.layers = { baseUrl: value };
  } else if (kind === "nix" && key === "cache") {
    reg.nix = { cache: value };
  } else if (kind === "oci" && key === "repo") {
    reg.oci = { repo: value };
  }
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

/**
 * Resolve `registry/name@tag` into cacheDir. Returns absolute path to cached layer dir.
 * Local registries: copy from `layers.baseUrl/<name>/`.
 * Remote http(s) baseUrl: fetch `<baseUrl>/<name>/<tag>/manifest.json` listing relative files (v1 simple).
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
  // Wipe so deleted/renamed source files cannot linger across pulls.
  if (existsSync(dest)) {
    rmSync(dest, { recursive: true, force: true });
  }
  mkdirSync(dest, { recursive: true });

  if (baseUrl.startsWith("http://") || baseUrl.startsWith("https://")) {
    await pullHttpLayer(baseUrl, parsed.name, parsed.tag, dest);
  } else {
    const src = join(baseUrl, parsed.name);
    if (!existsSync(src) || !statSync(src).isDirectory()) {
      throw new Error(`layer '${parsed.name}' not found under ${baseUrl}`);
    }
    copyDir(src, dest);
  }

  return dest;
}

/**
 * Publish a local layer directory to a named filesystem registry.
 * Layout matches pull: `{layers.baseUrl}/{name}/`. Tag is recorded in `.kit-push.json`.
 * HTTP(S) registries are not supported for push in this slice.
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

  const dest = join(baseUrl, parsed.name);
  // Contain published layer under registry baseUrl
  try {
    safeJoin(baseUrl, parsed.name);
  } catch (e) {
    throw new Error(`refusing to push outside registry root: ${String(e)}`);
  }

  const srcResolved = resolve(sourceDir);
  const destResolved = resolve(dest);
  if (srcResolved === destResolved) {
    throw new Error(
      `refusing to push: source and destination are the same path (${srcResolved})`,
    );
  }
  // Also refuse if dest is inside src (would delete source mid-copy) or vice versa.
  if (
    destResolved.startsWith(srcResolved + sep) ||
    srcResolved.startsWith(destResolved + sep)
  ) {
    throw new Error(
      `refusing to push: source and destination overlap (${srcResolved} vs ${destResolved})`,
    );
  }

  mkdirSync(dirname(dest), { recursive: true });
  // Replace existing published layer folder.
  if (existsSync(dest)) {
    rmSync(dest, { recursive: true, force: true });
  }
  copyDir(sourceDir, dest);
  writeFileSync(
    join(dest, ".kit-push.json"),
    JSON.stringify(
      {
        registry: parsed.registry,
        name: parsed.name,
        tag: parsed.tag,
        pushedAt: new Date().toISOString(),
      },
      null,
      2,
    ) + "\n",
  );
  return dest;
}

async function pullHttpLayer(
  baseUrl: string,
  name: string,
  tag: string,
  dest: string,
): Promise<void> {
  assertSafeSegment("layer name", name);
  assertSafeSegment("tag", tag);
  const root = baseUrl.replace(/\/$/, "");
  const manifestUrl = `${root}/${name}/${tag}/manifest.json`;
  const res = await fetch(manifestUrl);
  if (!res.ok) {
    throw new Error(`failed to fetch ${manifestUrl}: ${res.status}`);
  }
  const manifest = (await res.json()) as { files?: string[] };
  const files = manifest.files ?? [];
  for (const rel of files) {
    let out: string;
    try {
      out = safeJoin(dest, rel);
    } catch (e) {
      throw new Error(`manifest file path rejected '${rel}': ${String(e)}`);
    }
    const url = `${root}/${name}/${tag}/${rel.split(/[/\\]/).map(encodeURIComponent).join("/")}`;
    const fileRes = await fetch(url);
    if (!fileRes.ok) {
      throw new Error(`failed to fetch ${url}: ${fileRes.status}`);
    }
    mkdirSync(dirname(out), { recursive: true });
    await Bun.write(out, await fileRes.arrayBuffer());
  }
}

function copyDir(src: string, dest: string): void {
  mkdirSync(dest, { recursive: true });
  for (const entry of readdirSync(src, { withFileTypes: true })) {
    const from = join(src, entry.name);
    const to = join(dest, entry.name);
    if (entry.isDirectory()) {
      copyDir(from, to);
    } else if (entry.isFile()) {
      copyFileSync(from, to);
    }
  }
}

export function findKitConfig(cwd: string): string | null {
  if (process.env.KIT_CONFIG && existsSync(process.env.KIT_CONFIG)) {
    return process.env.KIT_CONFIG;
  }
  let dir = cwd;
  for (let i = 0; i < 12; i++) {
    const candidate = join(dir, "kit.toml");
    if (existsSync(candidate)) return candidate;
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return null;
}
