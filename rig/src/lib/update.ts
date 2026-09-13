import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const INSTALL_SH_URL = "https://rig.slopkit.dev/install.sh";

export type InstallerUpdateDeps = {
  fetch?: (url: string) => Promise<Response>;
  tmpPath?: string;
  exec?: (argv: string[]) => void;
};

export async function runInstallerUpdate(
  deps: InstallerUpdateDeps = {},
): Promise<number> {
  const fetchFn = deps.fetch ?? globalThis.fetch;
  const res = await fetchFn(INSTALL_SH_URL);
  if (!res.ok) {
    throw new Error(`rig: failed to download installer (${res.status})`);
  }
  const body = await res.text();
  if (!body.startsWith("#!/usr/bin/env bash")) {
    throw new Error("rig: downloaded installer is not a bash script");
  }
  const tmpPath =
    deps.tmpPath ?? join(mkdtempSync(join(tmpdir(), "rig-update-")), "install.sh");
  writeFileSync(tmpPath, body);

  if (deps.exec) {
    deps.exec(["bash", tmpPath]);
    return 0;
  }

  const proc = Bun.spawn(["bash", tmpPath], {
    stdin: "inherit",
    stdout: "inherit",
    stderr: "inherit",
  });
  return await proc.exited;
}
