import { join } from "node:path";
import { SecretSpec } from "secretspec";

export async function runSecretsCheck(root: string, agent: string): Promise<void> {
  const manifest = join(root, "agents", agent, "secretspec.toml");
  if (!(await Bun.file(manifest).exists())) {
    console.error(`error: missing ${manifest}`);
    process.exit(1);
  }

  const report = await SecretSpec.builder()
    .withPath(manifest)
    .withProfile("development")
    .withReason("kit secrets")
    .reportAsync();

  console.log(`secretspec ${report.profile}${report.scope ? ` scope=${report.scope}` : ""}`);
  for (const secret of report.secrets) {
    console.log(`  ${secret.name}\t${secret.status}${secret.required ? " required" : ""}`);
  }
}
