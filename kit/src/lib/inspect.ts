import { join } from "node:path";
import {
  highlightLayerNix,
  highlightSecrets,
  parseStackFromNix,
} from "./parse.ts";

export async function inspectTarget(root: string, name: string): Promise<void> {
  const layerDir = join(root, "layers", name);
  const agentDir = join(root, "agents", name);

  if (await Bun.file(join(layerDir, "default.nix")).exists() || await existsDir(layerDir)) {
    console.log(`=== layer: ${name} ===`);
    console.log(`path: layers/${name}`);
    if (await Bun.file(join(layerDir, "SKILL.md")).exists()) {
      console.log(`skill: layers/${name}/SKILL.md`);
    }
    if (await Bun.file(join(layerDir, "secretspec.toml")).exists()) {
      console.log(`secretspec: layers/${name}/secretspec.toml`);
    }
    const nix = Bun.file(join(layerDir, "default.nix"));
    if (await nix.exists()) {
      console.log("--- default.nix (mcp / skills) ---");
      for (const line of highlightLayerNix(await nix.text())) {
        console.log(line);
      }
    }
    const secrets = Bun.file(join(layerDir, "secretspec.toml"));
    if (await secrets.exists()) {
      console.log("--- secrets ---");
      for (const line of highlightSecrets(await secrets.text())) {
        console.log(line);
      }
    }
    return;
  }

  if (await existsDir(agentDir)) {
    console.log(`=== agent: ${name} ===`);
    console.log(`path: agents/${name}`);
    if (await Bun.file(join(agentDir, "secretspec.toml")).exists()) {
      console.log(`secretspec: agents/${name}/secretspec.toml`);
    }
    const nix = Bun.file(join(agentDir, "default.nix"));
    if (await nix.exists()) {
      console.log(await nix.text());
    }
    const secrets = Bun.file(join(agentDir, "secretspec.toml"));
    if (await secrets.exists()) {
      console.log("--- secretspec ---");
      console.log(await secrets.text());
    }
    return;
  }

  console.error(`error: unknown layer or agent '${name}'`);
  process.exit(1);
}

export async function stackOf(root: string, name: string): Promise<string[]> {
  const nixPath = join(root, "agents", name, "default.nix");
  const file = Bun.file(nixPath);
  if (!(await file.exists())) {
    console.error(`error: no agent '${name}'`);
    process.exit(1);
  }
  return parseStackFromNix(await file.text());
}

async function existsDir(path: string): Promise<boolean> {
  try {
    const stat = await Bun.file(path).stat();
    // Bun.file on a directory may not work; try readdir via glob
    void stat;
  } catch {
    // fall through
  }
  const probe = Bun.file(join(path, "."));
  try {
    // Prefer filesystem API
    const { readdir } = await import("node:fs/promises");
    await readdir(path);
    return true;
  } catch {
    void probe;
    return false;
  }
}
