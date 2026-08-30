/**
 * Materialize `.agent/` via the agent flake package (ADR flake architecture).
 *
 *   nix build ./agents/<name>#default -o .agent
 */
import { existsSync, readFileSync, readdirSync, lstatSync, realpathSync, rmSync } from "node:fs";
import { join } from "node:path";
import type { SandboxPolicy } from "./sandbox.ts";

export type MaterializeOptions = {
  /** Flake attribute; default `default`. Use `opencode` for harness build. */
  attr?: string;
  /** Override flake ref (default `./agents/<name>`). */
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

export async function materializeAgent(
  root: string,
  agentName: string,
  outDir: string,
  opts: MaterializeOptions = {},
): Promise<MaterializeResult> {
  const attr = opts.attr ?? "default";
  const flakeRef = opts.flakeRef ?? `./agents/${agentName}`;

  if (existsSync(outDir)) {
    rmSync(outDir, { recursive: true, force: true });
  }

  const installable = `${flakeRef}#${attr}`;
  const args = ["nix", "build", installable, "-o", outDir];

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
