import { join } from "node:path";

function resolveExecutable(cmd: string): string | null {
  return Bun.which(cmd);
}

export async function runDevenv(
  root: string,
  args: string[],
  opts: { replace?: boolean } = {},
): Promise<void> {
  const devenv = resolveExecutable("devenv");
  if (!devenv) {
    console.error("error: devenv not found. Install: https://devenv.sh/getting-started/");
    process.exit(1);
  }

  const proc = Bun.spawn([devenv, ...args], {
    cwd: root,
    stdin: "inherit",
    stdout: "inherit",
    stderr: "inherit",
    env: process.env,
  });

  const code = await proc.exited;
  if (opts.replace || code !== 0) {
    process.exit(code);
  }
}

export async function runSecretsCheck(root: string, agent: string): Promise<void> {
  const { evalAgent } = await import("./nix-eval.ts");
  let evaluated;
  try {
    evaluated = await evalAgent(root, agent);
  } catch (e) {
    console.error(`error: unknown agent '${agent}': ${e instanceof Error ? e.message : String(e)}`);
    process.exit(1);
  }

  const names: { name: string; required: boolean; description: string }[] = [];
  const seen = new Set<string>();
  for (const layerName of evaluated.compose) {
    const layer = evaluated.layers[layerName];
    if (!layer) continue;
    for (const [name, s] of Object.entries(layer.secrets)) {
      if (seen.has(name)) continue;
      seen.add(name);
      names.push({ name, required: s.required, description: s.description });
    }
  }

  const { loadSessionSecrets } = await import("./session-secrets.ts");
  const loaded = loadSessionSecrets(root, agent, join(root, ".agent"));
  console.log(`secrets ${agent}`);
  for (const secret of names) {
    const status = loaded.values[secret.name] ? "found" : "missing";
    console.log(
      `  ${secret.name}\t${status}${secret.required ? " required" : ""}`,
    );
  }
}
