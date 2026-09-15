/**
 * Single entrypoint for evaluating engine flake outputs.
 *
 * Catalog / layer / agent metadata come from the umbrella flake (`.#rig.catalog`)
 * or nested agent/layer flakes — never by regex-parsing default.nix.
 * See docs/adr/2026-08-30-flake-architecture-adr.md
 */
import { join } from "node:path";
import { resolveNix } from "./nix-bin.ts";
import { mapNixFailure } from "./errors.ts";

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

export type NixSecret = {
  description: string;
  required: boolean;
  default: string | null;
  secret: boolean;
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

export type NixTriggerProvider = {
  id: string;
  auth: {
    env: string;
    header: string | null;
    hmac: {
      header: string;
      algorithm: string;
      prefix: string;
      message: string;
    } | null;
  };
  routes: { path: string }[];
  kinds: Record<string, {
    match: { headers: Record<string, string | string[]>; payload: Record<string, string | string[]> };
    dedup: { header: string | null; payload: string | null };
    respond: { contentType: string; body: string } | null;
  }>;
};

export type NixTrigger = {
  name: string;
  provider: string;
  kind: string;
  prompt: string | null;
  handler: string | null;
};

export type NixLayer = {
  name: string;
  description: string;
  image: string | null;
  compose?: string[];
  depends: string[];
  enable: boolean;
  packages: string[];
  scripts: Record<string, { exec: string }>;
  skills: NixSkill[];
  models: NixModels;
  mcp: Record<string, NixMcpServer>;
  secrets: Record<string, NixSecret>;
  privileged: string[];
  sandbox: NixSandbox;
  files: NixFile[];
  hooks: NixHook[];
  triggerProvider: NixTriggerProvider | null;
  triggers: Record<string, NixTrigger>;
  dir: string;
};

export type NixAgent = {
  name: string;
  description: string;
  /** Public HTTPS avatar URL from `agent.avatar`. Empty when unset. */
  avatar?: string;
  composeDeclared: string[];
  compose: string[];
  skills?: NixSkill[];
  harnesses?: string[];
  secretGuard?: {
    enabled: boolean;
    protect: string[];
    privileged: string[];
  };
  layers: Record<string, NixLayer>;
  /** Collected trigger providers keyed by id (agent mode only). */
  triggerProviders?: Record<string, NixTriggerProvider>;
  /** Collected triggers in compose-then-agent order (agent mode only). */
  triggers?: NixTrigger[];
};

export type NixCatalog = {
  layers: Record<string, NixLayer>;
  agents: Record<
    string,
    {
      name: string;
      description: string;
      avatar?: string;
      composeDeclared: string[];
      compose: string[];
      skills?: NixSkill[];
      harnesses?: string[];
    }
  >;
};

const cache = new Map<string, unknown>();

async function nixEvalJson<T>(
  root: string,
  installable: string,
  context: {
    command?: string;
    target?: string;
    apply?: string;
    impure?: boolean;
  } = {},
): Promise<T> {
  const key = `${root}::${installable}::${context.apply ?? ""}`;
  if (cache.has(key)) return cache.get(key) as T;

  const nix = await resolveNix();
  const argv = [
    nix,
    "--extra-experimental-features",
    "nix-command",
    "--extra-experimental-features",
    "flakes",
    "eval",
    "--json",
    "--no-update-lock-file",
    "--no-write-lock-file",
  ];
  if (context.impure) argv.push("--impure");
  if (context.apply) argv.push("--apply", context.apply);
  argv.push(installable);
  const proc = Bun.spawn(argv, { cwd: root, stdout: "pipe", stderr: "pipe" });
  const [stdout, stderr, exitCode] = await Promise.all([
    new Response(proc.stdout).text(),
    new Response(proc.stderr).text(),
    proc.exited,
  ]);
  if (exitCode !== 0) {
    const detail = [stderr.trim(), stdout.trim()].filter(Boolean).join("\n") || `exit ${exitCode}`;
    throw new Error(mapNixFailure(detail, {
      command: context.command ?? "nix eval",
      target: context.target ?? installable,
    }));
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
  const raw = await nixEvalJson<{
    layers: Record<string, Omit<NixLayer, "depends"> & {
      depends?: string[];
      compose?: string[];
    }>;
    agents: Record<string, Omit<NixCatalog["agents"][string], "compose" | "composeDeclared"> & {
      compose?: string[];
      composeDeclared?: string[];
    }>;
  }>(root, ".#rig.catalog", { command: "rig inspect", target: "workspace catalog" });
  return {
    layers: Object.fromEntries(
      Object.entries(raw.layers).map(([name, layer]) => [
        name,
        { ...layer, depends: layer.depends ?? layer.compose ?? [] },
      ]),
    ),
    agents: Object.fromEntries(
      Object.entries(raw.agents).map(([name, agent]) => [
        name,
        {
          ...agent,
          composeDeclared: agent.composeDeclared ?? [],
          compose: agent.compose ?? [],
        },
      ]),
    ),
  };
}

export async function evalLayer(root: string, name: string): Promise<NixLayer> {
  let layer: Omit<NixLayer, "depends"> & { depends?: string[]; compose?: string[] };
  try {
    layer = await nixEvalJson(root, `.#rig.catalog.layers.${JSON.stringify(name)}`, {
      command: "rig inspect",
      target: `layer '${name}'`,
    });
  } catch {
    throw new Error(
      `layer '${name}' is not in this workspace\nor create it locally: rig new layer ${name}`,
    );
  }
  return { ...layer, depends: layer.depends ?? layer.compose ?? [] };
}

export async function evalAgent(root: string, name: string): Promise<NixAgent> {
  let agent: Omit<NixAgent, "compose" | "composeDeclared"> & {
    compose?: string[];
    composeDeclared?: string[];
  };
  try {
    agent = await nixEvalJson(root, `.#rig.catalog.agents.${JSON.stringify(name)}`, {
      command: "rig inspect",
      target: `agent '${name}'`,
    });
  } catch {
    throw new Error(`agent '${name}' not found (agents/${name}). Create it: rig new agent ${name}`);
  }
  return {
    ...agent,
    composeDeclared: agent.composeDeclared ?? [],
    compose: agent.compose ?? [],
  };
}

export async function evalLocalPath(
  root: string,
  modulePath: string,
  kind: "layer",
  name: string,
): Promise<NixLayer>;
export async function evalLocalPath(
  root: string,
  modulePath: string,
  kind: "agent",
  name: string,
): Promise<NixAgent>;
export async function evalLocalPath(
  root: string,
  modulePath: string,
  kind: "layer" | "agent",
  name: string,
): Promise<NixLayer | NixAgent> {
  const raw = await nixEvalJson<NixLayer | NixAgent>(root, ".#rig.inspect", {
    command: "rig inspect",
    target: modulePath,
    impure: true,
    apply: `inspect: inspect { path = builtins.toPath ${JSON.stringify(modulePath)}; kind = ${JSON.stringify(kind)}; name = ${JSON.stringify(name)}; }`,
  });
  if (kind === "layer") {
    const layer = raw as NixLayer;
    return { ...layer, depends: layer.depends ?? layer.compose ?? [] };
  }
  const agent = raw as NixAgent;
  return {
    ...agent,
    composeDeclared: agent.composeDeclared ?? [],
    compose: agent.compose ?? [],
  };
}

/** Resolve agent flake path for compose (nested flake). */
export function agentFlakeRef(root: string, agentName: string): string {
  return join(root, "agents", agentName);
}
