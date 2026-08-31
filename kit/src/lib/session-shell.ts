import { bwrapEnterArgs } from "../../../runtime/src/bwrap.ts";
import type { RuntimeSession } from "./runtime-client.ts";

export function sessionShellArgs(session: RuntimeSession): string[] {
  if (!session.fs) {
    throw new Error(`session ${session.name ?? session.id} has no prepared filesystem`);
  }

  return bwrapEnterArgs({
    rootStorePath: session.fs.rootStorePath,
    homeDir: session.fs.homeDir,
    workdirHostPath: session.fs.workdirHostPath,
    command: ["/bin/bash", "-i"],
  });
}

export async function enterSessionShell(session: RuntimeSession): Promise<void> {
  const argv = sessionShellArgs(session);
  const proc = Bun.spawn(argv, {
    stdin: "inherit",
    stdout: "inherit",
    stderr: "inherit",
    env: process.env,
  });
  process.exit(await proc.exited);
}
