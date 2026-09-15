import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { $ } from "bun";
import { pullImage, type PullResult } from "./pull-image.ts";
import type { KitConfig } from "./registry.ts";
import { resolveNix } from "./nix-bin.ts";
import { realizePulledImage } from "./realize-image.ts";
import { openRigDb, recordPulledImage } from "./local-images.ts";
import { kitDataDir } from "../../../runtime/src/session-fs.ts";

export type AddLayerDeps = {
  pull?: (ref: string, cfg: KitConfig) => Promise<PullResult>;
  nix?: () => Promise<string>;
  dataDir?: string;
  realize?: (result: PullResult, destStore: string) => Promise<void>;
};

const INPUT_NAME = /^[A-Za-z_][A-Za-z0-9_-]*$/;

export function declareFlakeInput(flakePath: string, name: string, url: string): void {
  if (!INPUT_NAME.test(name)) {
    throw new Error(`unsafe layer input name '${name}'`);
  }
  const text = readFileSync(flakePath, "utf8");
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  if (
    new RegExp(`\\binputs\\s*\\.\\s*(?:${escaped}|"${escaped}"|'${escaped}')\\s*(?:\\.|=)`).test(text) ||
    new RegExp(`\\binputs\\s*(?:"${escaped}"|'${escaped}')\\s*(?:\\.|=)`).test(text)
  ) {
    throw new Error(`layer input '${name}' is already declared`);
  }
  const declaration = `\n  inputs.${JSON.stringify(name)}.url = ${JSON.stringify(url)};\n`;
  const brace = text.indexOf("{");
  if (brace < 0) throw new Error(`workspace flake '${flakePath}' is invalid`);
  writeFileSync(flakePath, `${text.slice(0, brace + 1)}${declaration}${text.slice(brace + 1)}`);
}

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
  const dataDir = deps.dataDir ?? kitDataDir();
  await (deps.realize ??
    ((pulled, destStore) => realizePulledImage(pulled, destStore)))(
    result,
    join(dataDir, "store"),
  );
  const db = openRigDb(dataDir);
  try {
    recordPulledImage(db, result);
  } finally {
    db.close();
  }

  const workspaceFlake = join(workspace, "flake.nix");
  const workspaceLock = join(workspace, "flake.lock");
  const originalFlake = readFileSync(workspaceFlake, "utf8");
  const hadLock = existsSync(workspaceLock);
  const originalLock = hadLock ? readFileSync(workspaceLock, "utf8") : undefined;
  declareFlakeInput(workspaceFlake, result.card.name, flake.url);
  try {
    const nix = await (deps.nix ?? resolveNix)();
    const locked = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes flake update ${result.card.name}`
      .cwd(workspace).quiet().nothrow();
    if (locked.exitCode !== 0) {
      throw new Error(
        `could not add layer '${result.card.name}': ${locked.stderr.toString().trim() || locked.stdout.toString().trim()}`,
      );
    }
  } catch (error) {
    writeFileSync(workspaceFlake, originalFlake);
    if (hadLock) writeFileSync(workspaceLock, originalLock!);
    else rmSync(workspaceLock, { force: true });
    throw error;
  }
  return { name: result.card.name, url: flake.url, flakePath: result.flakePath ?? "" };
}
