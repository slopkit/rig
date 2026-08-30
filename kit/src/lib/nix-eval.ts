/**
 * Single entrypoint for evaluating kit Nix modules.
 *
 * All layer/agent metadata must flow through `nixEval` (or the typed helpers
 * below). Do not regex-parse default.nix anywhere else in the system.
 */
import { join } from "node:path";

export type NixSkill = {
  name: string;
  path: string | null;
  repo: string | null;
  skill: string | null;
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
  depends: string[];
  enable: boolean;
  skills: NixSkill[];
  mcp: Record<string, NixMcpServer>;
  secretspec: string | null;
  sandbox: NixSandbox;
  files: NixFile[];
  hooks: NixHook[];
  /** Absolute directory used for this layer (workspace or cache). */
  dir: string;
};

export type NixAgent = {
  name: string;
  description: string;
  stackDeclared: string[];
  /** Depends-expanded stack. */
  stack: string[];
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
    }
  >;
};

export type NixEvalMode = "catalog" | "layer" | "agent";

export type NixEvalRequest = {
  root: string;
  mode: NixEvalMode;
  name?: string;
  /** Optional map of layer name → absolute dir (registry cache overrides). */
  layerDirs?: Record<string, string>;
};

const cache = new Map<string, unknown>();

function cacheKey(req: NixEvalRequest): string {
  return JSON.stringify({
    root: req.root,
    mode: req.mode,
    name: req.name ?? "",
    layerDirs: req.layerDirs ?? {},
  });
}

function kitEvalPath(root: string): string {
  return join(root, "modules", "agent", "kit-eval.nix");
}

/**
 * Run `nix eval` against `modules/agent/kit-eval.nix` and parse JSON.
 * This is the only supported way to read layer/agent Nix declarations.
 */
export async function nixEval<T = unknown>(req: NixEvalRequest): Promise<T> {
  const key = cacheKey(req);
  if (cache.has(key)) return cache.get(key) as T;

  const evalFile = kitEvalPath(req.root);
  const layersJson = JSON.stringify(req.layerDirs ?? {});
  const name = req.name ?? "";

  // Build a small attrset call; paths must be Nix paths for imports to resolve.
  const expr = [
    `let`,
    `  root = ${JSON.stringify(req.root)};`,
    `  fn = import ${JSON.stringify(evalFile)};`,
    `in fn {`,
    `  root = /. + root;`,
    `  mode = ${JSON.stringify(req.mode)};`,
    `  name = ${JSON.stringify(name)};`,
    `  layersJson = ${JSON.stringify(layersJson)};`,
    `}`,
  ].join("\n");

  const proc = Bun.spawn(
    ["nix", "eval", "--impure", "--json", "--expr", expr],
    {
      cwd: req.root,
      stdout: "pipe",
      stderr: "pipe",
      env: {
        ...process.env,
        // Ensure <nixpkgs> resolves when NIX_PATH is empty (Determinate / flakehub).
        NIX_PATH: process.env.NIX_PATH || "nixpkgs=flake:nixpkgs",
      },
    },
  );

  const stdout = await new Response(proc.stdout).text();
  const stderr = await new Response(proc.stderr).text();
  const code = await proc.exited;
  if (code !== 0) {
    throw new Error(
      `nix eval failed (mode=${req.mode}${name ? ` name=${name}` : ""}): ${stderr.trim() || stdout.trim() || `exit ${code}`}`,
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

/** Drop in-process eval cache (tests / after writing layers). */
export function clearNixEvalCache(): void {
  cache.clear();
}

export async function evalCatalog(root: string, layerDirs?: Record<string, string>): Promise<NixCatalog> {
  return nixEval<NixCatalog>({ root, mode: "catalog", layerDirs });
}

export async function evalLayer(
  root: string,
  name: string,
  layerDirs?: Record<string, string>,
): Promise<NixLayer> {
  return nixEval<NixLayer>({ root, mode: "layer", name, layerDirs });
}

export async function evalAgent(
  root: string,
  name: string,
  layerDirs?: Record<string, string>,
): Promise<NixAgent> {
  return nixEval<NixAgent>({ root, mode: "agent", name, layerDirs });
}
