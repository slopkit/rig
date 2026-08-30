import { readdir } from "node:fs/promises";
import { join } from "node:path";
import { parseSkillDescription, parseStackFromNix } from "./parse.ts";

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

async function subdirs(dir: string): Promise<string[]> {
  try {
    const entries = await readdir(dir, { withFileTypes: true });
    return entries.filter((e) => e.isDirectory()).map((e) => e.name).sort();
  } catch {
    return [];
  }
}

export async function listLayers(root: string): Promise<LayerInfo[]> {
  const names = await subdirs(join(root, "layers"));
  const layers: LayerInfo[] = [];
  for (const name of names) {
    const path = join(root, "layers", name);
    const skill = Bun.file(join(path, "SKILL.md"));
    const description = skill.size
      ? parseSkillDescription(await skill.text())
      : "";
    layers.push({ name, description, path });
  }
  return layers;
}

export async function listAgents(root: string): Promise<AgentInfo[]> {
  const names = await subdirs(join(root, "agents"));
  const agents: AgentInfo[] = [];
  for (const name of names) {
    const path = join(root, "agents", name);
    const nixPath = join(path, "default.nix");
    const nixFile = Bun.file(nixPath);
    const stack = nixFile.size
      ? parseStackFromNix(await nixFile.text())
      : [];
    agents.push({ name, stack, path });
  }
  return agents;
}
