import { join } from "node:path";
import { which } from "./which.ts";

export async function runSecretsCheck(root: string, agent: string): Promise<void> {
  const manifest = join(root, "agents", agent, "secretspec.toml");
  if (!(await Bun.file(manifest).exists())) {
    console.error(`error: missing ${manifest}`);
    process.exit(1);
  }

  const secretspec = which("secretspec");
  if (!secretspec) {
    console.log("secretspec CLI not on PATH; showing manifest:");
    console.log(await Bun.file(manifest).text());
    return;
  }

  const proc = Bun.spawn(
    [secretspec, "check", "--config", manifest, "--profile", "development"],
    {
      cwd: root,
      stdin: "inherit",
      stdout: "inherit",
      stderr: "inherit",
      env: process.env,
    },
  );
  await proc.exited;
}
