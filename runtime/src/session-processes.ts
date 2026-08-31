import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { SessionRecord } from "./backends/types.ts";
import { bwrapEnterArgs } from "./bwrap.ts";

type McpServer = {
  command: string;
  args?: string[];
  env?: Record<string, string>;
};

const pidsBySession = new Map<string, Set<number>>();

export async function startSessionProcesses(
  session: SessionRecord,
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
            server.args.some((arg) => typeof arg !== "string")))
      ) {
        throw new Error(`invalid MCP server config: ${name}`);
      }

      const argv = bwrapEnterArgs({
        ...session.fs,
        command: [server.command, ...(server.args ?? [])],
      });
      const child = Bun.spawn(argv, {
        stdin: "ignore",
        stdout: "ignore",
        stderr: "ignore",
        ...(server.env
          ? { env: { ...process.env, ...server.env } }
          : {}),
      });
      pids.add(child.pid);
      child.unref();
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
