/**
 * Single entrypoint for evaluating kit flake outputs.
 *
 * Catalog / layer / agent metadata come from the umbrella flake (`.#kitCatalog`)
 * or nested agent/layer flakes — never by regex-parsing default.nix.
 * See docs/adr/2026-08-30-flake-architecture-adr.md
 */
import { join } from "node:path";
import { resolveAgentName } from "./resolve-agent.ts";

export type NixSkill = {
  name: string;
  path: string | null;
  repo: string | null;
  skill: string | null;
  rev: string | null;
  hash: string | null;
  layer?: string | null;
};

export type NixModelProvider = {
  name: string;
  kind: string;
  baseURL: string | null;
  apiKeyEnv: string | null;
  models: Record<string, { name: string }>;
};

export type NixModels = {
  default: string | null;
  providers: Record<string, NixModelProvider>;
};

export type NixMcpServer = {
  command: string;
  args: string[];
  description: string;
  secretsScope: string | null;
  env: Record<string, string>;
};

export type NixSandbox = {
  networkAllow: { domain?: string; ip?: string; cidr?: string }[];
  networkDeny: { domain?: string; ip?: string; cidr?: string }[];
  fsWriteAllow: string[];
  fsWriteDeny: string[];
};

export type NixFile = {
  path: string;
  source: string;
  mergeable: boolean;
};

export type NixHook = {
  id: string;
  command: string;
};

export type NixLayer = {
  name: string;
  description: string;
  image: string | null;
  depends: string[];
  enable: boolean;
  packages: string[];
  scripts: Record<string, { exec: string }>;
  skills: NixSkill[];
  models: NixModels;
  mcp: Record<string, NixMcpServer>;
  secretspec: string | null;
  sandbox: NixSandbox;
  files: NixFile[];
  hooks: NixHook[];
  dir: string;
};

export type NixAgent = {
  name: string;
  description: string;
  stackDeclared: string[];
  stack: string[];
  skills?: NixSkill[];
  harnesses?: string[];
  layers: Record<string, NixLayer>;
};

export type NixCatalog = {
  layers: Record<string, NixLayer>;
  agents: Record<
    string,
    {
      name: string;
      description: string;
      stackDeclared: string[];
      stack: string[];
      skills?: NixSkill[];
      harnesses?: string[];
    }
  >;
};

const cache = new Map<string, unknown>();

async function nixEvalJson<T>(root: string, installable: string): Promise<T> {
  const key = `${root}::${installable}`;
  if (cache.has(key)) return cache.get(key) as T;

  // --no-*-lock-file: monorepo path inputs must not trigger lock rewrites
  // (git+file:// + mutable path locks → NixOS/nix#12320).
  const proc = Bun.spawn(
    ["nix", "eval", "--json", "--no-update-lock-file", "--no-write-lock-file", installable],
    {
      cwd: root,
      stdout: "pipe",
      stderr: "pipe",
      env: { ...process.env },
    },
  );
  const stdout = await new Response(proc.stdout).text();
  const stderr = await new Response(proc.stderr).text();
  const code = await proc.exited;
  if (code !== 0) {
    throw new Error(
      `nix eval ${installable} failed: ${stderr.trim() || stdout.trim() || `exit ${code}`}`,
    );
  }
  let parsed: T;
  try {
    parsed = JSON.parse(stdout) as T;
  } catch (e) {
    throw new Error(`nix eval returned invalid JSON: ${String(e)}\n${stdout.slice(0, 500)}`);
  }
  cache.set(key, parsed);
  return parsed;
}

export function clearNixEvalCache(): void {
  cache.clear();
}

export async function evalCatalog(root: string): Promise<NixCatalog> {
  return nixEvalJson<NixCatalog>(root, ".#kitCatalog");
}

export async function evalLayer(root: string, name: string): Promise<NixLayer> {
  const catalog = await evalCatalog(root);
  const layer = catalog.layers[name];
  if (!layer) throw new Error(`unknown layer '${name}'`);
  return layer;
}

export async function evalAgent(root: string, name: string): Promise<NixAgent> {
  const catalog = await evalCatalog(root);
  const resolved = resolveAgentName(name, Object.values(catalog.agents));
  const summary = catalog.agents[resolved.name];
  if (!summary) throw new Error(`unknown agent '${name}'`);
  // Full agent eval: layers from catalog + stack from agent summary.
  return {
    ...summary,
    layers: catalog.layers,
  };
}

/** Resolve agent flake path for compose (nested flake). */
export function agentFlakeRef(root: string, agentName: string): string {
  return join(root, "agents", agentName);
}
