import { join } from "node:path";
import { evalCatalog } from "./nix-eval.ts";
import { parseSkillDescription } from "./parse.ts";

export type LayerInfo = {
  name: string;
  description: string;
  path: string;
};

export type AgentInfo = {
  name: string;
  stack: string[];
  path: string;
};

export async function listLayers(root: string): Promise<LayerInfo[]> {
  const catalog = await evalCatalog(root);
  const layers: LayerInfo[] = [];
  for (const [name, layer] of Object.entries(catalog.layers)) {
    let description = layer.description;
    if (!description) {
      const skill = Bun.file(join(layer.dir, "SKILL.md"));
      if (await skill.exists()) {
        description = parseSkillDescription(await skill.text());
      }
    }
    layers.push({ name, description, path: layer.dir });
  }
  return layers.sort((a, b) => a.name.localeCompare(b.name));
}

export async function listAgents(root: string): Promise<AgentInfo[]> {
  const catalog = await evalCatalog(root);
  return Object.entries(catalog.agents)
    .map(([name, agent]) => ({
      name,
      stack: agent.stack,
      path: join(root, "agents", name),
    }))
    .sort((a, b) => a.name.localeCompare(b.name));
}
