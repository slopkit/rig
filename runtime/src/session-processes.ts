import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { SessionRecord } from "./backends/types.ts";
import { bwrapEnterArgs } from "./bwrap.ts";
import { applySecretGuard } from "./secret-guard.ts";

type McpServer = {
  command: string;
  args?: string[];
  env?: Record<string, string>;
};

const pidsBySession = new Map<string, Set<number>>();

export function sessionHasProcesses(sessionId: string): boolean {
  return (pidsBySession.get(sessionId)?.size ?? 0) > 0;
}

export function mergeMcpEnv(
  serverEnv: Record<string, string> | undefined,
  sessionEnv: Record<string, string> | undefined,
): Record<string, string> {
  return { ...(serverEnv ?? {}), ...(sessionEnv ?? {}) };
}

export async function startSessionProcesses(
  session: SessionRecord,
  opts: { env?: Record<string, string> } = {},
): Promise<void> {
  if (!session.fs) {
    throw new Error(`session ${session.id} has no filesystem`);
  }

  let contents: string;
  try {
    contents = await readFile(join(session.fs.homeDir, "mcp.json"), "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
    throw error;
  }

  const config = JSON.parse(contents) as {
    mcpServers?: Record<string, McpServer>;
  };
  const servers = config.mcpServers ?? {};
  const pids = pidsBySession.get(session.id) ?? new Set<number>();
  pidsBySession.set(session.id, pids);

  try {
    for (const [name, server] of Object.entries(servers)) {
      if (
        typeof server.command !== "string" ||
        !server.command ||
        (server.args !== undefined &&
          (!Array.isArray(server.args) ||
            server.args.some((arg) => typeof arg !== "string"))) ||
        (server.env !== undefined &&
          (typeof server.env !== "object" ||
            server.env === null ||
            Object.values(server.env).some((value) => typeof value !== "string")))
      ) {
        throw new Error(`invalid MCP server config: ${name}`);
      }

      // Declared `env` goes through bwrap --setenv, not the host environment:
      // with --clearenv this is the only way the server sees its config, and
      // nothing else from the host leaks into it. Session env wins over a
      // same-named static `mcp.json` value.
      const merged = mergeMcpEnv(server.env, opts.env);
      const guard = await applySecretGuard({
        sessionId: session.id,
        homeDir: session.fs.homeDir,
        rootStorePath: session.fs.rootStorePath,
        processId: `mcp:${name}`,
        env: merged,
      });
      const argv = bwrapEnterArgs({
        ...session.fs,
        command: [server.command, ...(server.args ?? [])],
        clearEnv: true,
        env: guard.env,
        extraArgs: guard.extraArgs,
      });
      const child = Bun.spawn(argv, {
        stdin: "ignore",
        stdout: "ignore",
        stderr: "ignore",
      });
      pids.add(child.pid);
      child.unref();

      void child.exited.then((code) => {
        // A dead MCP server must not take the session down, but it must not
        // die silently either.
        if (code !== 0) {
          console.error(
            `[rig-runtime] MCP server '${name}' for session ${session.id} ` +
              `exited with code ${code}`,
          );
        }
        pids.delete(child.pid);
      });
    }
  } catch (error) {
    terminatePids(pids);
    pidsBySession.delete(session.id);
    throw error;
  }
}

export async function stopSessionProcesses(
  session: SessionRecord,
): Promise<void> {
  const pids = pidsBySession.get(session.id);
  if (!pids) return;

  pidsBySession.delete(session.id);
  terminatePids(pids);
}

function terminatePids(pids: Set<number>): void {
  for (const pid of pids) {
    try {
      process.kill(pid, "SIGTERM");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error;
    }
  }
}
