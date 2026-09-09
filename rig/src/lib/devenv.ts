import { join } from "node:path";
import { SecretSpec } from "secretspec";
import { formatSecretSpecError } from "./secretspec-s3.ts";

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
  const manifest = join(root, "agents", agent, "secretspec.toml");
  if (!(await Bun.file(manifest).exists())) {
    console.error(`error: missing ${manifest}`);
    process.exit(1);
  }

  try {
    const report = await SecretSpec.builder()
      .withPath(manifest)
      .withProfile("development")
      .withReason("rig secrets")
      .reportAsync();

    console.log(`secretspec ${report.profile}${report.scope ? ` scope=${report.scope}` : ""}`);
    for (const secret of report.secrets) {
      console.log(`  ${secret.name}\t${secret.status}${secret.required ? " required" : ""}`);
    }
  } catch (e) {
    console.error(`error: ${formatSecretSpecError(e)}`);
    process.exit(1);
  }
}
