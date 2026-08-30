/**
 * Materialize composed agent artifacts by building `modules/agent/materialize.nix`.
 *
 * Composition (files, sandbox, skills, mcp, secretspec) happens in Nix.
 * This module only runs `nix build` and copies the store output to `outDir`.
 * Optional impure post-steps: GitHub skill fetch.
 */
import {
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import type { SandboxPolicy } from "./sandbox.ts";
import { fetchGithubSkill as defaultFetchGithubSkill } from "./skills-github.ts";

export type MaterializeOptions = {
  layerDirs?: Record<string, string>;
  fetchGithubSkills?: boolean;
  fetchGithubSkill?: typeof defaultFetchGithubSkill;
};

export type MaterializeResult = {
  outDir: string;
  files: string[];
  sandbox: SandboxPolicy;
  skills: string[];
  mcpServers: string[];
  errors: string[];
  /** Nix store path that was built. */
  storePath: string;
};

function shouldFetchGithub(opts: MaterializeOptions): boolean {
  if (opts.fetchGithubSkills !== undefined) return opts.fetchGithubSkills;
  return process.env.KIT_FETCH_GITHUB_SKILLS !== "0";
}

function materializeNixFile(root: string): string {
  return join(root, "modules", "agent", "materialize.nix");
}

/** Copy a nix store output into a user-writable directory (store modes are 0555). */
function copyStoreToWritable(src: string, dest: string): void {
  mkdirSync(dest, { recursive: true });
  for (const ent of readdirSync(src, { withFileTypes: true })) {
    const from = join(src, ent.name);
    const to = join(dest, ent.name);
    if (ent.isDirectory()) copyStoreToWritable(from, to);
    else writeFileSync(to, readFileSync(from));
  }
}

/** Build the agent derivation and return its store path. */
export async function nixMaterializeBuild(
  root: string,
  agentName: string,
  layerDirs?: Record<string, string>,
): Promise<string> {
  const file = materializeNixFile(root);
  if (!existsSync(file)) {
    throw new Error(`missing materialize expression: ${file}`);
  }

  const proc = Bun.spawn(
    [
      "nix",
      "build",
      "--impure",
      "--no-link",
      "--print-out-paths",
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
      JSON.stringify(layerDirs ?? {}),
    ],
    {
      cwd: root,
      stdout: "pipe",
      stderr: "pipe",
      env: {
        ...process.env,
        NIX_PATH: process.env.NIX_PATH || "nixpkgs=flake:nixpkgs",
      },
    },
  );

  const stdout = await new Response(proc.stdout).text();
  const stderr = await new Response(proc.stderr).text();
  const code = await proc.exited;
  if (code !== 0) {
    throw new Error(
      `nix materialize failed for agent '${agentName}': ${stderr.trim() || stdout.trim() || `exit ${code}`}`,
    );
  }

  const storePath = stdout.trim().split(/\s+/).pop();
  if (!storePath || !existsSync(storePath)) {
    throw new Error(`nix materialize produced no store path:\n${stdout}\n${stderr}`);
  }
  return storePath;
}

/**
 * Materialize agent `agentName` into `outDir` via Nix derivation.
 * Stack/composition come from Nix — not from a hand-built TypeScript merge.
 */
export async function materializeAgent(
  root: string,
  agentName: string,
  outDir: string,
  opts: MaterializeOptions = {},
): Promise<MaterializeResult> {
  const errors: string[] = [];
  const storePath = await nixMaterializeBuild(root, agentName, opts.layerDirs);

  if (existsSync(outDir)) {
    rmSync(outDir, { recursive: true, force: true });
  }
  copyStoreToWritable(storePath, outDir);

  // Optional impure GitHub skill resolution (network) — not part of the pure derivation.
  if (shouldFetchGithub(opts)) {
    const fetchSkill = opts.fetchGithubSkill ?? defaultFetchGithubSkill;
    const skillsRoot = join(outDir, "skills");
    if (existsSync(skillsRoot)) {
      for (const name of readdirSync(skillsRoot)) {
        const refPath = join(skillsRoot, name, "skill-ref.json");
        if (!existsSync(refPath)) continue;
        const ref = JSON.parse(readFileSync(refPath, "utf8")) as {
          repo?: string;
          skill?: string | null;
        };
        if (!ref.repo) continue;
        try {
          await fetchSkill(ref.repo, ref.skill ?? undefined, join(skillsRoot, name));
          writeFileSync(
            refPath,
            JSON.stringify({ ...ref, fetched: true }, null, 2) + "\n",
          );
        } catch (e) {
          errors.push(`GitHub skill '${name}' fetch failed (${ref.repo}): ${String(e)}`);
        }
      }
    }
  }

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
      if (statSync(abs).isDirectory()) walk(abs, rel);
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
    errors,
    storePath,
  };
}
