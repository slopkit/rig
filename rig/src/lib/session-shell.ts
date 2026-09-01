import { existsSync } from "node:fs";
import { bwrapEnterArgs } from "../../../runtime/src/bwrap.ts";
import type { RuntimeSession } from "./runtime-client.ts";
import { assertRequiredSecrets, loadAgentSecrets } from "./session-secrets.ts";
import { resolveRoot } from "./root.ts";

/** Statuses with no live root to enter — same set attach refuses. */
const UNAVAILABLE_STATUSES = new Set(["stopped", "failed", "suspended"]);

function label(session: RuntimeSession): string {
  return session.name ?? session.id;
}

export function assertSessionShellAvailable(session: RuntimeSession): void {
  if (UNAVAILABLE_STATUSES.has(session.status)) {
    const hint =
      session.status === "suspended"
        ? `run \`rig sessions resume ${label(session)}\` first`
        : "start a new session";
    throw new Error(
      `refusing rig shell: session ${label(session)} status is ` +
        `'${session.status}' — ${hint}`,
    );
  }

  if (!session.fs) {
    throw new Error(
      `session ${label(session)} has no prepared filesystem — ` +
        "recreate it after restarting the runtime " +
        "(`kill $(cat \"$XDG_CONFIG_HOME/rig/runtime.pid\" 2>/dev/null || cat ~/.config/rig/runtime.pid)`; " +
        "then `rig sessions create …` again). " +
        "Older runtimes omit `fs` on create.",
    );
  }
}

export function sessionShellArgs(
  session: RuntimeSession,
  extraEnv: Record<string, string> = {},
): string[] {
  assertSessionShellAvailable(session);
  const fs = session.fs!;

  return bwrapEnterArgs({
    rootStorePath: fs.rootStorePath,
    homeDir: fs.homeDir,
    workdirHostPath: fs.workdirHostPath,
    command: ["/bin/bash", "-i"],
    clearEnv: true,
    env: {
      SHELL: "/bin/bash",
      PS1: "rig> ",
      RIG_SESSION_ID: session.id,
      RIG_SESSION_NAME: session.name ?? "",
      RIG_AGENT: session.agent,
      KIT_SESSION_ID: session.id,
      KIT_SESSION_NAME: session.name ?? "",
      KIT_AGENT: session.agent,
      ...extraEnv,
    },
  });
}

/** The runtime records these paths at create time; they can vanish afterwards. */
function assertSessionPathsExist(session: RuntimeSession): void {
  const missing = (
    [
      ["root", session.fs!.rootStorePath],
      ["home", session.fs!.homeDir],
      ["workdir", session.fs!.workdirHostPath],
    ] as const
  ).filter(([, path]) => !existsSync(path));

  if (missing.length > 0) {
    throw new Error(
      `session ${label(session)} filesystem is incomplete: ` +
        missing.map(([kind, path]) => `${kind} missing at ${path}`).join(", ") +
        " — recreate the session",
    );
  }
}

export async function enterSessionShell(session: RuntimeSession): Promise<void> {
  assertSessionShellAvailable(session);
  assertSessionPathsExist(session);
  const secrets = await loadAgentSecrets(resolveRoot(), session.agent);
  assertRequiredSecrets(secrets);
  const argv = sessionShellArgs(session, secrets.values);
  const proc = Bun.spawn(argv, {
    stdin: "inherit",
    stdout: "inherit",
    stderr: "inherit",
    env: process.env,
  });
  process.exit(await proc.exited);
}
