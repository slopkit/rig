/**
 * Materialize `.agent/` via the monorepo umbrella package (ADR flake architecture).
 *
 *   nix build .#agents-<name> -o .agent
 *   nix build .#agents-<name>-opencode -o .agent
 *
 * Uses the root flake (nixpkgs-only lock) so composition does not depend on
 * relative path: flake inputs, which become mutable locks under git+file://.
 */
import { realpathSync, rmSync } from "node:fs";
import { join } from "node:path";
import { $ } from "bun";
import { resolveNix } from "./nix-bin.ts";
import type { SandboxPolicy } from "./sandbox.ts";
import { flakeInstallable, hostNixSystem, type NixSystem } from "./nix-system.ts";

export type MaterializeOptions = {
  /** Flake attribute; default `default`. `opencode` is an alias of default. */
  attr?: string;
  /**
   * Override flake installable (default monorepo `.#agents-<name>` /
   * `.#agents-<name>-opencode`).
   */
  flakeRef?: string;
  /** Target Nix system. Cross uses `.#cross.<system>.agents-<name>`. */
  system?: NixSystem;
};

export type MaterializeResult = {
  outDir: string;
  files: string[];
  sandbox: SandboxPolicy;
  skills: string[];
  mcpServers: string[];
  errors: string[];
  storePath: string;
};

/** Map agent name + attr → root flake package installable. */
export function monorepoAgentInstallable(
  agentName: string,
  attr = "default",
  system: NixSystem = hostNixSystem(),
): string {
  const name =
    attr === "opencode"
      ? `agents-${agentName}-opencode`
      : attr === "default"
        ? `agents-${agentName}`
        : null;
  if (!name) return `./agents/${agentName}#${attr}`;
  return flakeInstallable(".", name, system);
}

export async function materializeAgent(
  root: string,
  agentName: string,
  outDir: string,
  opts: MaterializeOptions = {},
): Promise<MaterializeResult> {
  const attr = opts.attr ?? "default";
  const installable = opts.flakeRef
    ? `${opts.flakeRef}#${attr}`
    : monorepoAgentInstallable(agentName, attr, opts.system);

  if (await Bun.file(outDir).exists()) {
    rmSync(outDir, { recursive: true, force: true });
  }

  const nix = await resolveNix();
  const result = await $`${nix} --extra-experimental-features nix-command --extra-experimental-features flakes build --no-update-lock-file --no-write-lock-file ${installable} -o ${outDir}`
    .cwd(root)
    .quiet()
    .nothrow();
  if (result.exitCode !== 0) {
    const stderr = result.stderr.toString().trim();
    const stdout = result.stdout.toString().trim();
    throw new Error(
      `nix build ${installable} failed: ${stderr || stdout || `exit ${result.exitCode}`}`,
    );
  }

  if (!(await Bun.file(join(outDir, "compose.json")).exists())) {
    throw new Error(`nix build ${installable} -o ${outDir} produced no output`);
  }

  const storePath = realpathSync(outDir);
  const compose = JSON.parse(await Bun.file(join(outDir, "compose.json")).text()) as {
    skills?: string[];
    mcpServers?: string[];
  };
  const sandbox = JSON.parse(
    await Bun.file(join(outDir, "sandbox.json")).text(),
  ) as SandboxPolicy;

  const files: string[] = [];
  const glob = new Bun.Glob("**/*");
  for await (const rel of glob.scan({ cwd: outDir, onlyFiles: true })) {
    files.push(rel);
  }
  files.sort();

  return {
    outDir,
    files,
    sandbox,
    skills: compose.skills ?? [],
    mcpServers: compose.mcpServers ?? [],
    errors: [],
    storePath,
  };
}
