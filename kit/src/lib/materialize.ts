/**
 * Materialize `.agent/` by running `nix build -o <outDir>`.
 *
 * No Bun/Node copying of store outputs — Nix owns the build product.
 * See AGENTS.md “Nix builds — do not reimplement in TypeScript”.
 */
import { existsSync, readFileSync, readdirSync, lstatSync, realpathSync, rmSync } from "node:fs";
import { join } from "node:path";
import type { SandboxPolicy } from "./sandbox.ts";

export type MaterializeOptions = {
  layerDirs?: Record<string, string>;
  /** Forwarded to materialize.nix (`opencode` writes harness plugin into the drv). */
  harness?: "" | "opencode";
};

export type MaterializeResult = {
  outDir: string;
  files: string[];
  sandbox: SandboxPolicy;
  skills: string[];
  mcpServers: string[];
  errors: string[];
  /** Realized nix store path behind outDir (symlink target). */
  storePath: string;
};

function materializeNixFile(root: string): string {
  return join(root, "modules", "agent", "materialize.nix");
}

/**
 * `nix build -o outDir` — outDir becomes a symlink to the store derivation.
 * Kit must not reconstitute the tree with filesystem copies.
 */
export async function materializeAgent(
  root: string,
  agentName: string,
  outDir: string,
  opts: MaterializeOptions = {},
): Promise<MaterializeResult> {
  const file = materializeNixFile(root);
  if (!existsSync(file)) {
    throw new Error(`missing materialize expression: ${file}`);
  }

  // `nix build -o` will not replace an existing path.
  if (existsSync(outDir)) {
    rmSync(outDir, { recursive: true, force: true });
  }

  const harness = opts.harness ?? "";
  const args = [
    "nix",
    "build",
    "--impure",
    "-f",
    file,
    "--argstr",
    "root",
    root,
    "--argstr",
    "name",
    agentName,
    "--argstr",
    "layersJson",
    JSON.stringify(opts.layerDirs ?? {}),
    "--argstr",
    "harness",
    harness,
    "-o",
    outDir,
  ];

  const proc = Bun.spawn(args, {
    cwd: root,
    stdout: "pipe",
    stderr: "pipe",
    env: {
      ...process.env,
      NIX_PATH: process.env.NIX_PATH || "nixpkgs=flake:nixpkgs",
    },
  });

  const stdout = await new Response(proc.stdout).text();
  const stderr = await new Response(proc.stderr).text();
  const code = await proc.exited;
  if (code !== 0) {
    throw new Error(
      `nix materialize failed for agent '${agentName}': ${stderr.trim() || stdout.trim() || `exit ${code}`}`,
    );
  }

  if (!existsSync(outDir)) {
    throw new Error(`nix build -o ${outDir} produced no output`);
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
