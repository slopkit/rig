import { existsSync, readFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import type { SessionRecord } from "./backends/types.ts";
import { bwrapEnterArgs } from "./bwrap.ts";
import { runtimeLog } from "./log.ts";

export type ServiceWorkHttp = {
  kind: "http";
  url: string;
};

export type SessionService = {
  command: string[];
  env?: Record<string, string>;
  ready?: { tcp: string; timeoutMs?: number };
  work?: ServiceWorkHttp;
};

export type ServicesFile = {
  services: Record<string, SessionService>;
};

const pidsBySession = new Map<string, Set<number>>();

export function readServicesJson(homeDir: string): ServicesFile | null {
  const path = join(homeDir, "services.json");
  if (!existsSync(path)) return null;
  const parsed = JSON.parse(readFileSync(path, "utf8")) as ServicesFile;
  if (!parsed.services || typeof parsed.services !== "object") {
    throw new Error("services.json: services must be an object");
  }
  return parsed;
}

export function primaryWorkService(
  services: ServicesFile,
): SessionService | null {
  for (const service of Object.values(services.services)) {
    if (service.work?.kind === "http") return service;
  }
  return null;
}

export async function waitTcpReady(
  hostPort: string,
  timeoutMs: number,
): Promise<void> {
  const [host, portStr] = hostPort.split(":");
  const port = Number(portStr);
  if (!host || !Number.isFinite(port)) {
    throw new Error(`invalid ready.tcp: ${hostPort}`);
  }
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const ok = await new Promise<boolean>((resolve) => {
      let settled = false;
      const socket = connect({ host, port });
      const finish = (ready: boolean): void => {
        if (settled) return;
        settled = true;
        socket.removeAllListeners();
        socket.destroy();
        resolve(ready);
      };
      socket.setTimeout(Math.max(1, deadline - Date.now()), () =>
        finish(false),
      );
      socket.on("connect", () => finish(true));
      socket.on("error", () => finish(false));
    });
    if (ok) return;
    await Bun.sleep(50);
  }
  throw new Error(`service ready timeout waiting for ${hostPort}`);
}

export async function startSessionServices(
  session: SessionRecord,
): Promise<void> {
  if (!session.fs) {
    throw new Error(`session ${session.id} has no filesystem`);
  }
  const file = readServicesJson(session.fs.homeDir);
  if (!file) return;
  const pids = pidsBySession.get(session.id) ?? new Set<number>();
  pidsBySession.set(session.id, pids);

  try {
    for (const [name, service] of Object.entries(file.services)) {
      if (
        !Array.isArray(service.command) ||
        service.command.length === 0 ||
        service.command.some((arg) => typeof arg !== "string")
      ) {
        throw new Error(
          `services.json: ${name}.command must be a non-empty string array`,
        );
      }
      const argv = bwrapEnterArgs({
        ...session.fs,
        command: service.command,
        clearEnv: true,
        ...(service.env ? { env: service.env } : {}),
      });
      runtimeLog(`session ${session.name ?? session.id} service start name=${name}`);
      const child = Bun.spawn(argv, {
        stdin: "ignore",
        stdout: "ignore",
        stderr: "ignore",
      });
      pids.add(child.pid);
      child.unref();
      void child.exited.then((code) => {
        if (code !== 0) {
          console.error(
            `[rig-runtime] service '${name}' for session ${session.id} exited with code ${code}`,
          );
        }
        pids.delete(child.pid);
      });
      if (service.ready?.tcp) {
        await waitTcpReady(
          service.ready.tcp,
          service.ready.timeoutMs ?? 60_000,
        );
      }
    }
  } catch (error) {
    terminatePids(pids);
    pidsBySession.delete(session.id);
    throw error;
  }
}

export async function stopSessionServices(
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
