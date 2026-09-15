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
import { isWorkspaceRoot } from "./root.ts";

export type PushSource = {
  dir: string;
  kind: ImageKind;
  name: string;
};

export function isKitWorkspace(dir: string): boolean {
  return isWorkspaceRoot(dir) ||
    (existsSync(join(dir, "agents")) && existsSync(join(dir, "layers")));
}

function readText(path: string): string | null {
  if (!existsSync(path) || !statSync(path).isFile()) return null;
  return readFileSync(path, "utf8");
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

  let kind: ImageKind | null = kindFromWorkspacePath(kitRoot, dir);
  if (!kind && flake) {
    if (/\bagent\s*=/.test(flake)) kind = "agent";
    else if (/\blayer\s*=/.test(flake)) kind = "layer";
  }
  if (!kind && def) kind = "layer";
  if (!kind) return null;

  return {
    dir: resolve(dir),
    kind,
    name: basename(resolve(dir)),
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
        `no agent or layer config in '${search}' — expected a flake with an agent or layer output`,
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
