import { join } from "node:path";
import { evalCatalog } from "./nix-eval.ts";

export type LayerInfo = {
  name: string;
  description: string;
  path: string;
};

export type AgentInfo = {
  name: string;
  compose: string[];
  path: string;
};

export async function listLayers(root: string): Promise<LayerInfo[]> {
  const catalog = await evalCatalog(root);
  return Object.entries(catalog.layers)
    .map(([name, layer]) => ({
      name,
      description: layer.description,
      path: join(root, "layers", name),
    }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

export async function listAgents(root: string): Promise<AgentInfo[]> {
  const catalog = await evalCatalog(root);
  return Object.entries(catalog.agents)
    .map(([name, agent]) => ({
      name,
      compose: agent.compose,
      path: join(root, "agents", name),
    }))
    .sort((a, b) => a.name.localeCompare(b.name));
}
