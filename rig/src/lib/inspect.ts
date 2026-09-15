import { existsSync, statSync } from "node:fs";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import type { ArtifactCard } from "./card.ts";
import { evalAgent, evalLayer, evalLocalPath, type NixAgent, type NixCatalog, type NixLayer } from "./nix-eval.ts";
import { isImageRepoRef } from "./image-ref.ts";
import { isKitRoot } from "./root.ts";
import { kitDataDir } from "../../../runtime/src/session-fs.ts";
import { listLocalInspectImages, openRigDb, type LocalInspectImage } from "./local-images.ts";

export type InspectCatalog = NixCatalog;
export type InspectPulled = Pick<LocalInspectImage, "kind" | "name" | "tag" | "image">;
export type InspectTarget = {
  source: "local" | "pulled";
  kind: "layer" | "agent";
  name: string;
  tag?: string;
  path?: string;
  pulled?: LocalInspectImage;
};

export function isExplicitInspectPath(raw: string): boolean {
  if (/^https?:\/\//.test(raw) || isImageRepoRef(raw)) return false;
  return isAbsolute(raw) || raw === "." || raw === ".." || raw.startsWith("./") ||
    raw.startsWith("../") || raw.includes("/");
}

function isPulledInspectRef(raw: string): boolean {
  const input = raw.trim();
  return isImageRepoRef(input) || /^[A-Za-z0-9._-]+@[A-Za-z0-9._-]+$/.test(input);
}

export function resolveInspectTarget(
  raw: string,
  opts: { cwd: string; catalog: InspectCatalog; pulled: InspectPulled[] },
): InspectTarget {
  const input = raw.trim();
  if (isExplicitInspectPath(input)) {
    const resolved = resolve(opts.cwd, input);
    if (!existsSync(resolved)) throw new Error(`no layer or agent at ${input}`);
    const path = statSync(resolved).isDirectory() ? join(resolved, "default.nix") : resolved;
    if (basename(path) !== "default.nix" || !existsSync(path)) {
      throw new Error(`no layer or agent at ${input}`);
    }
    const artifactDir = dirname(path);
    const parent = basename(dirname(artifactDir));
    const name = basename(artifactDir);
    const kind =
      parent === "agents" ? "agent" :
      parent === "layers" ? "layer" :
      opts.catalog.agents[name] ? "agent" : "layer";
    return {
      source: "local",
      kind,
      name,
      path,
    };
  }

  const localLayer = opts.catalog.layers[input];
  if (localLayer) return { source: "local", kind: "layer", name: input, path: localLayer.dir };
  const localAgent = opts.catalog.agents[input];
  if (localAgent) return { source: "local", kind: "agent", name: input };

  const pulled = opts.pulled.find((item) =>
    item.image === input ||
    `${item.name}@${item.tag}` === input ||
    (item.name === input && item.tag === "latest") ||
    (isImageRepoRef(input) && item.image === input),
  );
  if (pulled) return { source: "pulled", kind: pulled.kind, name: pulled.name, tag: pulled.tag, pulled: pulled as LocalInspectImage };
  throw new Error(`unknown layer or agent '${raw}'`);
}

export async function inspectTarget(
  root: string,
  name: string,
  cwd = process.cwd(),
): Promise<void> {
  const db = openRigDb(kitDataDir());
  try {
    const pulled = listLocalInspectImages(db);
    // Image refs are never local paths or catalog names. Resolve them from
    // the pulled index before evaluating RIG_ROOT, which may be unavailable.
    if (isPulledInspectRef(name)) {
      const target = resolveInspectTarget(name, {
        cwd,
        catalog: { layers: {}, agents: {} },
        pulled,
      });
      console.log(formatPulledInspect(JSON.parse(target.pulled!.card) as ArtifactCard));
      return;
    }
    if (isExplicitInspectPath(name)) {
      const target = resolveInspectTarget(name, {
        cwd,
        catalog: { layers: {}, agents: {} },
        pulled,
      });
      if (target.kind === "layer") {
        printLayer(await evalLocalPath(root, target.path!, "layer", target.name));
      } else {
        printAgent(await evalLocalPath(root, target.path!, "agent", target.name));
      }
      return;
    }
    const workspace = isKitRoot(root);
    if (workspace) {
      const layerPath = join(root, "layers", name, "default.nix");
      if (existsSync(layerPath)) {
        printLayer(await evalLayer(root, name));
        return;
      }
      const agentPath = join(root, "agents", name, "default.nix");
      if (existsSync(agentPath)) {
        printAgent(await evalAgent(root, name));
        return;
      }
      try {
        printLayer(await evalLayer(root, name));
        return;
      } catch {
        try {
          printAgent(await evalAgent(root, name));
          return;
        } catch {
          // Fall through to the pulled inventory.
        }
    }
    }
    const target = resolveInspectTarget(name, {
      cwd,
      catalog: { layers: {}, agents: {} },
      pulled,
    });
    console.log(formatPulledInspect(JSON.parse(target.pulled!.card) as ArtifactCard));
  } finally {
    db.close();
  }
}

export function formatPulledInspect(card: ArtifactCard): string {
  const lines = [
    `=== ${card.kind}: ${card.name} ===`,
    "source: pulled image",
    `image: ${card.image}`,
    `description: ${card.description}`,
  ];
  if (card.storePath) lines.push(`store path: ${card.storePath}`);
  if (card.materializeStorePath) lines.push(`materialize store path: ${card.materializeStorePath}`);
  lines.push(`compose: ${card.compose.join(" → ") || "(none)"}`);
  lines.push(`depends: ${card.depends.join(", ") || "(none)"}`);
  lines.push(`skills: ${(card.skillDetails?.map((s) => s.name) ?? card.skills).join(", ") || "(none)"}`);
  lines.push(`mcp: ${(card.mcpServers?.map((s) => s.name) ?? card.mcp).join(", ") || "(none)"}`);
  lines.push(`secrets: ${card.secrets.map((s) => s.name).join(", ") || "(none)"}`);
  lines.push(`sandbox: network=${card.sandboxRules?.networkAllow.join(", ") || card.sandbox.networkAllow} writes=${card.sandboxRules?.writeAllow.join(", ") || card.sandbox.writeAllow}`);
  return lines.join("\n");
}

function printAgent(agent: NixAgent): void {
  console.log(`=== agent: ${agent.name} ===`);
  console.log("source: local workspace");
  console.log(`description: ${agent.description}`);
  console.log(`compose (declared): ${agent.composeDeclared.join(" → ") || "(none)"}`);
  console.log(`compose (resolved): ${agent.compose.join(" → ")}`);
  if (agent.skills?.length) console.log(`skills: ${agent.skills.map((s) => s.name).join(", ")}`);
  if (agent.harnesses?.length) console.log(`harnesses: ${agent.harnesses.join(", ")}`);
  console.log("layers:");
  for (const n of agent.compose) {
    const l = agent.layers[n];
    if (l) console.log(`  ${n}: skills=${l.skills.length} mcp=${Object.keys(l.mcp).length} hooks=${l.hooks.length}`);
  }
}

function printLayer(layer: NixLayer): void {
  console.log(`=== layer: ${layer.name} ===`);
  console.log("source: local workspace");
  console.log(`path: ${layer.dir}`);
  console.log(`description: ${layer.description}`);
  if (layer.image) console.log(`image: ${layer.image}`);
  if (layer.compose?.length) console.log(`compose: ${layer.compose.join(" → ")}`);
  console.log(`depends: ${layer.depends.join(", ") || "(none)"}`);
  console.log(`skills: ${layer.skills.map((s) => s.name).join(", ") || "(none)"}`);
  console.log(`mcp: ${Object.keys(layer.mcp).join(", ") || "(none)"}`);
  console.log(`sandbox: allowNet=${layer.sandbox.networkAllow.length} denyNet=${layer.sandbox.networkDeny.length} writeAllow=${layer.sandbox.fsWriteAllow.length}`);
  console.log(`files: ${layer.files.map((f) => f.path).join(", ") || "(none)"}`);
  console.log(`hooks: ${layer.hooks.map((h) => h.id).join(", ") || "(none)"}`);
  const secretNames = Object.keys(layer.secrets);
  if (secretNames.length) console.log(`secrets: ${secretNames.join(", ")}`);
}

/** Layer depends map from Nix catalog (for tests / compose helpers). */
export async function loadLayerDecls(
  root: string,
): Promise<Record<string, { depends: string[] }>> {
  const catalog = await evalCatalog(root);
  const out: Record<string, { depends: string[] }> = {};
  for (const [n, layer] of Object.entries(catalog.layers)) {
    out[n] = { depends: layer.depends };
  }
  return out;
}
