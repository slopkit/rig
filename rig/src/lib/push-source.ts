/**
 * Locate agent/layer config for `rig push <image> [path]`.
 * When path is omitted, search the current directory (then the repo workspace).
 */
import { existsSync, readFileSync, statSync } from "node:fs";
import { basename, dirname, join, relative, resolve } from "node:path";
import {
  parseImageRef,
  type ImageKind,
  type ImageRef,
} from "./image-ref.ts";

export type PushSource = {
  dir: string;
  kind: ImageKind;
  name: string;
};

export function isKitWorkspace(dir: string): boolean {
  return existsSync(join(dir, "agents")) && existsSync(join(dir, "layers"));
}

function readText(path: string): string | null {
  if (!existsSync(path) || !statSync(path).isFile()) return null;
  return readFileSync(path, "utf8");
}

function readImportedNix(dir: string): string {
  const seen = new Set<string>();
  const chunks: string[] = [];
  const queue = ["flake.nix", "default.nix"].map((name) => join(dir, name));
  let hops = 0;
  while (queue.length > 0 && hops < 8) {
    const path = resolve(queue.shift() as string);
    if (seen.has(path)) continue;
    seen.add(path);
    const text = readText(path);
    if (text == null) continue;
    hops += 1;
    chunks.push(text);
    const fromDir = dirname(path);
    for (const match of text.matchAll(/import\s+(\.\.?\/[^\s;]+)/g)) {
      const rel = (match[1] ?? "").replace(/['"]/g, "");
      if (rel) queue.push(resolve(fromDir, rel));
    }
  }
  return chunks.join("\n");
}

function substituteRole(name: string, text: string): string {
  if (!name.includes("${role}")) return name;
  const role = text.match(/\brole\s*=\s*"([^"]+)"/)?.[1];
  return role ? name.replaceAll("${role}", role) : name;
}

function nameFromAgentNix(text: string): string | null {
  const kitAgent = text.match(/kitAgent\s*=\s*\{[\s\S]*?name\s*=\s*"([^"]+)"/);
  if (kitAgent) return substituteRole(kitAgent[1], text);
  const agent = text.match(/\bagent\s*=\s*\{[\s\S]*?name\s*=\s*"([^"]+)"/);
  if (agent) return substituteRole(agent[1], text);
  return null;
}

function nameFromLayerNix(text: string): string | null {
  const layers = text.match(/kitLayers\.([A-Za-z0-9._-]+)/);
  if (layers) return layers[1];
  const meta = text.match(/kitLayerMeta\.([A-Za-z0-9._-]+)/);
  if (meta) return meta[1];
  const attr = text.match(/agent\.layers(?:\.(\w+)|"([^"]+)")/);
  if (attr) return attr[1] ?? attr[2] ?? null;
  return null;
}

function kindFromWorkspacePath(kitRoot: string, dir: string): ImageKind | null {
  const rel = relative(resolve(kitRoot), resolve(dir)).replaceAll("\\", "/");
  const parts = rel.split("/").filter(Boolean);
  if (parts[0] === "agents" && parts[1]) return "agent";
  if (parts[0] === "layers" && parts[1]) return "layer";
  return null;
}

/** Inspect a directory for flake/default.nix agent or layer config. */
export function inspectPushDir(dir: string, kitRoot: string): PushSource | null {
  if (!existsSync(dir) || !statSync(dir).isDirectory()) return null;
  if (isKitWorkspace(dir)) return null;

  const flake = readText(join(dir, "flake.nix"));
  const def = readText(join(dir, "default.nix"));
  const combined = readImportedNix(dir);

  let kind: ImageKind | null = kindFromWorkspacePath(kitRoot, dir);
  if (!kind && flake) {
    if (/\bkitAgent\b/.test(flake)) kind = "agent";
    else if (/\bkitLayers\b/.test(flake) || /\bkitLayerMeta\b/.test(flake)) kind = "layer";
  }
  if (!kind && def) {
    if (/\bagent\.layers\b/.test(def) && !/\bagent\s*=\s*\{/.test(def)) kind = "layer";
    else if (/\bagent\s*=\s*\{/.test(def) && /\bname\s*=/.test(def)) kind = "agent";
    else if (/\bagent\.layers\b/.test(def)) kind = "layer";
  }
  if (!kind) return null;

  const named =
    kind === "agent" ? nameFromAgentNix(combined) : nameFromLayerNix(combined);
  return {
    dir: resolve(dir),
    kind,
    name: named ?? basename(resolve(dir)),
  };
}

function lookupInWorkspace(
  kitRoot: string,
  imageName: string,
  kindHint?: ImageKind,
): PushSource | null {
  const agentDir = join(kitRoot, "agents", imageName);
  const layerDir = join(kitRoot, "layers", imageName);
  const tryAgent = () => inspectPushDir(agentDir, kitRoot);
  const tryLayer = () => inspectPushDir(layerDir, kitRoot);

  if (kindHint === "layer") return tryLayer();
  if (kindHint === "agent") return tryAgent();
  return tryAgent() ?? tryLayer();
}

function findConfigUp(from: string, kitRoot: string): PushSource | null {
  let dir = resolve(from);
  const stop = resolve(kitRoot);
  for (let i = 0; i < 10; i++) {
    const found = inspectPushDir(dir, kitRoot);
    if (found) return found;
    if (dir === stop) break;
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return null;
}

export function findPushSource(opts: {
  cwd: string;
  path?: string;
  imageName: string;
  kitRoot: string;
  kindHint?: ImageKind;
}): PushSource {
  const { cwd, path, imageName, kitRoot, kindHint } = opts;
  const search = path ? resolve(cwd, path) : resolve(cwd);

  if (path) {
    const found = inspectPushDir(search, kitRoot);
    if (!found) {
      throw new Error(
        `no agent config in '${search}' — expected a flake with kitAgent or a layer flake`,
      );
    }
    return found;
  }

  if (isKitWorkspace(search)) {
    const found = lookupInWorkspace(search, imageName, kindHint);
    if (found) return found;
    throw new Error(
      `no agent config for '${imageName}' — looked in ${join(search, "agents", imageName)} and ${join(search, "layers", imageName)}`,
    );
  }

  const nearby = findConfigUp(search, kitRoot);
  if (nearby) return nearby;

  if (isKitWorkspace(kitRoot)) {
    const found = lookupInWorkspace(kitRoot, imageName, kindHint);
    if (found) return found;
  }

  throw new Error(
    `no agent config for '${imageName}' in '${search}' — pass a path to the agent or layer directory`,
  );
}

function kindHintFromDest(dest: string): ImageKind | undefined {
  if (/\/agents\//.test(dest)) return "agent";
  if (/\/layers\//.test(dest)) return "layer";
  return undefined;
}

/** Resolve `rig push <image> [path]` to a canonical image ref. */
export function resolvePushImage(opts: {
  dest: string;
  path?: string;
  cwd: string;
  kitRoot: string;
}): ImageRef {
  const hint = kindHintFromDest(opts.dest);
  const parsed = parseImageRef(opts.dest, undefined, hint ?? "agent");
  const source = findPushSource({
    cwd: opts.cwd,
    path: opts.path,
    imageName: parsed.name,
    kitRoot: opts.kitRoot,
    kindHint: hint,
  });
  const ref = parseImageRef(opts.dest, undefined, source.kind);
  if (ref.name !== source.name) {
    throw new Error(
      `push source '${source.name}' does not match image name '${ref.name}' (${opts.dest})`,
    );
  }
  return ref;
}
