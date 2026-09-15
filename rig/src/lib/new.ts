import {
  existsSync,
  mkdirSync,
  readdirSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { isWorkspaceRoot } from "./root.ts";
import { createEmptyWorkspace } from "./workspace.ts";

type ArtifactKind = "layer" | "agent";

function assertSafeName(name: string): void {
  if (
    !name ||
    name === "." ||
    name === ".." ||
    name.startsWith("-") ||
    !/^[A-Za-z0-9_][A-Za-z0-9_-]*$/.test(name)
  ) {
    throw new Error(`unsafe name '${name}'`);
  }
}

function ensureEmptyOrMissing(dir: string, label: string): void {
  if (!existsSync(dir)) return;
  if (!readdirSync(dir).length) return;
  throw new Error(`${label} '${dir}' exists and is not empty`);
}

function findWorkspaceRoot(start: string): string | undefined {
  let dir = resolve(start);
  while (true) {
    if (isWorkspaceRoot(dir)) return dir;
    const parent = dirname(dir);
    if (parent === dir) return undefined;
    dir = parent;
  }
}

export function writeWorkspace(dir: string): void {
  createEmptyWorkspace(dir);
}

function moduleTemplate(kind: ArtifactKind, name: string, layerNames: string[]): string {
  if (kind === "layer") {
    return `{ pkgs, ... }:\n{\n  description = "";\n  packages = [ ];\n}\n`;
  }
  const compose = layerNames.map((layer) => `layers.${layer}`).join(" ");
  return `{ layers, ... }:\n{\n  name = "${name}";\n  description = "";\n  compose = [ ${compose} ];\n}\n`;
}

export function createArtifact(
  cwd: string,
  kind: ArtifactKind,
  name: string,
): { workspace: string; path: string; initialized: boolean } {
  assertSafeName(name);
  const discovered = findWorkspaceRoot(cwd);
  const workspace = discovered ?? resolve(cwd);
  let initialized = false;
  if (!discovered) {
    ensureEmptyOrMissing(workspace, "workspace");
    writeWorkspace(workspace);
    initialized = true;
  }

  const parent = join(workspace, `${kind}s`);
  const artifact = join(parent, name);
  const otherKind = join(workspace, `${kind === "layer" ? "agents" : "layers"}`, name);
  if (existsSync(artifact) || existsSync(otherKind)) {
    throw new Error(`${kind} '${name}' already exists`);
  }
  mkdirSync(artifact, { recursive: true });
  const layerNames =
    kind === "agent" && existsSync(join(workspace, "layers"))
      ? readdirSync(join(workspace, "layers"), { withFileTypes: true })
          .filter((entry) => entry.isDirectory() && existsSync(join(workspace, "layers", entry.name, "default.nix")))
          .map((entry) => entry.name)
          .sort()
      : [];
  writeFileSync(join(artifact, "default.nix"), moduleTemplate(kind, name, layerNames));
  return { workspace, path: artifact, initialized };
}
