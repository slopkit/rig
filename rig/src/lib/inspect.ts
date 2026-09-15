import { existsSync } from "node:fs";
import { isAbsolute, resolve } from "node:path";
import type { ArtifactCard } from "./card.ts";
import { evalCatalog, evalAgent, type NixAgent, type NixCatalog, type NixLayer } from "./nix-eval.ts";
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
  return isAbsolute(raw) || raw === "." || raw === ".." || raw.startsWith("./") ||
    raw.startsWith("../") || raw.startsWith(`${process.cwd()}/`);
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
    const path = resolve(opts.cwd, input);
    if (!existsSync(path)) throw new Error(`inspect path not found: ${input}`);
    const parts = path.split("/");
    const parent = parts.at(-2);
    const name = parts.at(-1)!;
    const kind = parent === "agents" ? "agent" : parent === "layers" ? "layer" : undefined;
    const local =
      (kind === "agent" ? opts.catalog.agents[name] : kind === "layer" ? opts.catalog.layers[name] : undefined) ??
      opts.catalog.layers[name] ??
      opts.catalog.agents[name];
    if (!local) throw new Error(`unknown local layer or agent path '${input}'`);
    return {
      source: "local",
      kind: kind ?? (opts.catalog.layers[name] ? "layer" : "agent"),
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

export async function inspectTarget(root: string, name: string): Promise<void> {
  const db = openRigDb(kitDataDir());
  try {
    const pulled = listLocalInspectImages(db);
    // Image refs are never local paths or catalog names. Resolve them from
    // the pulled index before evaluating RIG_ROOT, which may be unavailable.
    if (isPulledInspectRef(name)) {
      const target = resolveInspectTarget(name, {
        cwd: process.cwd(),
        catalog: { layers: {}, agents: {} },
        pulled,
      });
      console.log(formatPulledInspect(JSON.parse(target.pulled!.card) as ArtifactCard));
      return;
    }
    const workspace = isKitRoot(root);
    let catalog: NixCatalog = { layers: {}, agents: {} };
    if (workspace) catalog = await evalCatalog(root);
    const target = resolveInspectTarget(name, { cwd: process.cwd(), catalog, pulled });
    if (target.source === "pulled") {
      console.log(formatPulledInspect(JSON.parse(target.pulled!.card) as ArtifactCard));
      return;
    }
    if (target.kind === "layer") {
      printLayer(catalog.layers[target.name]!);
      return;
    }
    printAgent(await evalAgent(root, target.name));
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
  lines.push(`compose: ${card.stack.join(" → ") || "(none)"}`);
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
