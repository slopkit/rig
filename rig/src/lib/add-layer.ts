import { existsSync } from "node:fs";
import { join, resolve } from "node:path";
import { $ } from "bun";
import { pullImage, type PullResult } from "./pull-image.ts";
import type { KitConfig } from "./registry.ts";
import { resolveNix } from "./nix-bin.ts";

export type AddLayerDeps = {
  pull?: (ref: string, cfg: KitConfig) => Promise<PullResult>;
  nix?: () => Promise<string>;
};

/**
 * Pull the published layer payload, then add exactly one input to the
 * workspace. Dependencies named by the layer are deliberately not traversed.
 */
export async function addLayer(
  cwd: string,
  ref: string,
  cfg: KitConfig,
  deps: AddLayerDeps = {},
): Promise<{ name: string; url: string; flakePath: string }> {
  const workspace = resolve(cwd);
  if (!existsSync(join(workspace, "flake.nix"))) {
    throw new Error(`rig add requires a workspace flake.nix in '${workspace}'`);
  }
  const result = await (deps.pull ?? (async (image, config) => pullImage(image, config, { kind: "layer" })))(ref, cfg);
  const flake = result.card.flake;
  if (!flake) {
    throw new Error(
      `layer '${result.card.name}' has no flake archive; rig pull still works for run`,
    );
  }
  const nix = await (deps.nix ?? resolveNix)();
  const locked = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes flake lock --override-input ${result.card.name} ${flake.url}`
    .cwd(workspace).quiet().nothrow();
  if (locked.exitCode !== 0) {
    throw new Error(
      `could not add layer '${result.card.name}': ${locked.stderr.toString().trim() || locked.stdout.toString().trim()}`,
    );
  }
  return { name: result.card.name, url: flake.url, flakePath: result.flakePath ?? "" };
}
