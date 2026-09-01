/**
 * Materialize `.agent/` via the monorepo umbrella package (ADR flake architecture).
 *
 *   nix build .#agents-<name> -o .agent
 *   nix build .#agents-<name>-opencode -o .agent
 *
 * Uses the root flake (nixpkgs-only lock) so composition does not depend on
 * relative path: flake inputs, which become mutable locks under git+file://.
 */
import { existsSync, readFileSync, readdirSync, lstatSync, realpathSync, rmSync } from "node:fs";
import { join } from "node:path";
import type { SandboxPolicy } from "./sandbox.ts";

export type MaterializeOptions = {
  /** Flake attribute; default `default`. `opencode` is an alias of default. */
  attr?: string;
  /**
   * Override flake installable (default monorepo `.#agents-<name>` /
   * `.#agents-<name>-opencode`).
   */
  flakeRef?: string;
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
export function monorepoAgentInstallable(agentName: string, attr = "default"): string {
  if (attr === "opencode") return `.#agents-${agentName}-opencode`;
  if (attr === "default") return `.#agents-${agentName}`;
  return `./agents/${agentName}#${attr}`;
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
    : monorepoAgentInstallable(agentName, attr);

  if (existsSync(outDir)) {
    rmSync(outDir, { recursive: true, force: true });
  }

  const args = [
    "nix",
    "build",
    "--no-update-lock-file",
    "--no-write-lock-file",
    installable,
    "-o",
    outDir,
  ];

  const proc = Bun.spawn(args, {
    cwd: root,
    stdout: "pipe",
    stderr: "pipe",
    env: { ...process.env },
  });

  const stdout = await new Response(proc.stdout).text();
  const stderr = await new Response(proc.stderr).text();
  const code = await proc.exited;
  if (code !== 0) {
    throw new Error(
      `nix build ${installable} failed: ${stderr.trim() || stdout.trim() || `exit ${code}`}`,
    );
  }

  if (!existsSync(outDir)) {
    throw new Error(`nix build ${installable} -o ${outDir} produced no output`);
  }

  const storePath = realpathSync(outDir);
  const stack = JSON.parse(readFileSync(join(outDir, "stack.json"), "utf8")) as {
    skills?: string[];
    mcpServers?: string[];
  };
  const sandbox = JSON.parse(
    readFileSync(join(outDir, "sandbox.json"), "utf8"),
  ) as SandboxPolicy;

  const files: string[] = [];
  const walk = (dir: string, prefix = "") => {
    for (const ent of readdirSync(dir)) {
      const abs = join(dir, ent);
      const rel = prefix ? `${prefix}/${ent}` : ent;
      if (lstatSync(abs).isDirectory()) walk(abs, rel);
      else files.push(rel);
    }
  };
  walk(outDir);

  return {
    outDir,
    files,
    sandbox,
    skills: stack.skills ?? [],
    mcpServers: stack.mcpServers ?? [],
    errors: [],
    storePath,
  };
}
