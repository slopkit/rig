import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import {
  connectAcpWork,
  type AcpWorkClient,
} from "./acp-work.ts";
import type { SessionRecord } from "./backends/types.ts";
import { bwrapEnterArgs, formatBwrapSpawnHint } from "./bwrap.ts";
import { applySecretGuard } from "./secret-guard.ts";
import { runtimeLog } from "./log.ts";
import {
  getSessionLogStore,
  type ProcessChannel,
  type SessionLogStore,
} from "./session-logs.ts";

export type ServiceWorkHttp = {
  kind: "http";
  url: string;
};

export type ServiceWorkAcp = {
  kind: "acp";
};

export type ServiceWork = ServiceWorkHttp | ServiceWorkAcp;

export type SessionService = {
  command: string[];
  env?: Record<string, string>;
  ready?: { tcp: string; timeoutMs?: number };
  work?: ServiceWork;
};

export type ServicesFile = {
  services: Record<string, SessionService>;
};

const pidsBySession = new Map<string, Set<number>>();
const stdinBySession = new Map<
  string,
  { write: (data: Uint8Array) => void }
>();
const acpWorkBySession = new Map<string, AcpWorkClient>();

export function getAcpWork(sessionId: string): AcpWorkClient | undefined {
  return acpWorkBySession.get(sessionId);
}

export function registerAcpWork(
  sessionId: string,
  client: AcpWorkClient,
): void {
  acpWorkBySession.set(sessionId, client);
}

export function unregisterAcpWork(
  sessionId: string,
  client?: AcpWorkClient,
): void {
  if (client && acpWorkBySession.get(sessionId) !== client) return;
  acpWorkBySession.delete(sessionId);
}

export function sessionHasAgentProcess(sessionId: string): boolean {
  const pids = pidsBySession.get(sessionId);
  return pids !== undefined && pids.size > 0;
}

export function writeAgentStdin(sessionId: string, data: Uint8Array): boolean {
  const stdin = stdinBySession.get(sessionId);
  if (!stdin) return false;
  stdin.write(data);
  return true;
}

export function readServicesJson(homeDir: string): ServicesFile | null {
  const path = join(homeDir, "services.json");
  if (!existsSync(path)) return null;
  const parsed = JSON.parse(readFileSync(path, "utf8")) as ServicesFile;
  if (!parsed.services || typeof parsed.services !== "object") {
    throw new Error("services.json: services must be an object");
  }
  return parsed;
}

export function writeServicesJson(homeDir: string, file: ServicesFile): void {
  writeFileSync(
    join(homeDir, "services.json"),
    `${JSON.stringify(file, null, 2)}\n`,
  );
}

export function primaryWorkService(
  services: ServicesFile,
): SessionService | null {
  for (const service of Object.values(services.services)) {
    if (
      service.work?.kind === "http" ||
      service.work?.kind === "acp"
    ) {
      return service;
    }
  }
  return null;
}

/**
 * Listen address a service declares, as `host:port`. Layers emit a template
 * default (`127.0.0.1:3583`); the runtime rebinds it per session.
 */
export function serviceAddress(service: SessionService): string | null {
  if (service.ready?.tcp) return service.ready.tcp;
  if (service.work?.kind === "http") {
    try {
      const url = new URL(service.work.url);
      const port = url.port || (url.protocol === "https:" ? "443" : "80");
      return `${url.hostname}:${port}`;
    } catch {
      return null;
    }
  }
  return null;
}

/**
 * Bind a free loopback TCP port. Sessions share the host network namespace, so
 * two sessions of the same agent would otherwise fight over the layer default.
 */
export async function allocateEphemeralPort(
  host = "127.0.0.1",
): Promise<number> {
  const server = Bun.listen({
    hostname: host,
    port: 0,
    socket: { data() {}, open() {}, close() {}, error() {} },
  });
  const port = server.port;
  server.stop(true);
  return port;
}

/** Replace the declared listen address everywhere the service refers to it. */
export function rebindService(
  service: SessionService,
  port: number,
): SessionService {
  const declared = serviceAddress(service);
  if (!declared) return service;
  const host = declared.slice(0, declared.lastIndexOf(":"));
  const bound = `${host}:${port}`;
  if (bound === declared) return service;
  const swap = (value: string): string => value.split(declared).join(bound);
  const out: SessionService = { ...service };
  if (service.env) {
    out.env = Object.fromEntries(
      Object.entries(service.env).map(([key, value]) => [key, swap(value)]),
    );
  }
  if (service.ready) out.ready = { ...service.ready, tcp: bound };
  if (service.work?.kind === "http") {
    out.work = { ...service.work, url: withPort(service.work.url, port) };
  }
  return out;
}

/** Rewrite the port of a URL, keeping scheme, host and path. */
function withPort(rawUrl: string, port: number): string {
  try {
    const url = new URL(rawUrl);
    url.port = String(port);
    return url.toString();
  } catch {
    return rawUrl;
  }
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
  opts: {
    /**
     * Session secrets. Merged under `service.env` so layer-declared `FLUE_*`
     * (and the runtime's rebound listen address) always win.
     */
    env?: Record<string, string>;
    allocatePort?: (host: string) => Promise<number>;
    logs?: SessionLogStore;
    acpHandshakeTimeoutMs?: number;
  } = {},
): Promise<void> {
  if (!session.fs) {
    throw new Error(`session ${session.id} has no filesystem`);
  }
  const declared = readServicesJson(session.fs.homeDir);
  if (!declared) return;
  const label = session.name ?? session.id;
  const allocate = opts.allocatePort ?? allocateEphemeralPort;
  const logs = opts.logs ?? getSessionLogStore();

  const bound: ServicesFile = { services: {} };
  for (const [name, service] of Object.entries(declared.services)) {
    if (
      !Array.isArray(service.command) ||
      service.command.length === 0 ||
      service.command.some((arg) => typeof arg !== "string")
    ) {
      throw new Error(
        `services.json: ${name}.command must be a non-empty string array`,
      );
    }
    const address = serviceAddress(service);
    if (!address) {
      bound.services[name] = service;
      continue;
    }
    const host = address.slice(0, address.lastIndexOf(":"));
    bound.services[name] = rebindService(service, await allocate(host));
  }
  // Later `runSessionHarness` / `deliverHttpWork` read the bound work URL.
  writeServicesJson(session.fs.homeDir, bound);

  const pids = pidsBySession.get(session.id) ?? new Set<number>();
  pidsBySession.set(session.id, pids);

  try {
    for (const [name, service] of Object.entries(bound.services)) {
      let acpClient: AcpWorkClient | undefined;
      const guard = await applySecretGuard({
        sessionId: session.id,
        homeDir: session.fs.homeDir,
        rootStorePath: session.fs.rootStorePath,
        processId: `service:${name}`,
        env: { ...opts.env, ...service.env },
      });
      const argv = bwrapEnterArgs({
        ...session.fs,
        command: service.command,
        clearEnv: true,
        // Best effort: bwrap tears the sandbox down with the runtime.
        unsharePid: true,
        dieWithParent: true,
        env: guard.env,
        extraArgs: guard.extraArgs,
      });
      runtimeLog(
        `session ${label} service start name=${name}` +
          (service.ready?.tcp ? ` listen=${service.ready.tcp}` : ""),
      );
      logs.append(session.id, {
        stream: "process",
        channel: "stdout",
        category: "service",
        text:
          `service start name=${name}` +
          (service.ready?.tcp ? ` listen=${service.ready.tcp}` : "") +
          "\n",
      });
      const child = Bun.spawn(argv, {
        stdin: "pipe",
        stdout: "pipe",
        stderr: "pipe",
      });
      pids.add(child.pid);
      child.unref();
      const input = child.stdin;
      if (input && !service.work && !stdinBySession.has(session.id)) {
        stdinBySession.set(session.id, {
          write(data) {
            input.write(data);
            (input as { flush?: () => number | void }).flush?.();
          },
        });
      }
      let stderrText = "";
      if (service.work?.kind !== "acp") {
        void pumpProcessStream(child.stdout, session.id, "stdout", logs);
      }
      void pumpProcessStream(child.stderr, session.id, "stderr", logs, (text) => {
        stderrText += text;
      });
      void child.exited.then((code) => {
        if (code !== 0) {
          console.error(
            `[rig-runtime] service '${name}' for session ${session.id} exited with code ${code}`,
          );
        }
        pids.delete(child.pid);
        if (acpClient) unregisterAcpWork(session.id, acpClient);
        if (pids.size === 0) stdinBySession.delete(session.id);
      });
      if (service.ready?.tcp) {
        const timeoutMs = service.ready.timeoutMs ?? 60_000;
        const outcome = await Promise.race([
          child.exited.then((code) => ({ kind: "exit" as const, code })),
          waitTcpReady(service.ready.tcp, timeoutMs).then(() => ({
            kind: "ready" as const,
          })),
        ]);
        if (outcome.kind === "exit") {
          await Bun.sleep(50);
          throw new Error(
            `service '${name}' exited with code ${outcome.code}${formatBwrapSpawnHint(stderrText)}` +
              (stderrText.trim() ? `: ${stderrText.trim().slice(-800)}` : ""),
          );
        }
      }
      if (service.work?.kind === "acp") {
        if (!child.stdin || !child.stdout) {
          throw new Error(`ACP service '${name}' requires piped stdin and stdout`);
        }
        acpClient = await connectAcpWork(
          {
            stdin: child.stdin,
            stdout: child.stdout,
          },
          opts.acpHandshakeTimeoutMs === undefined
            ? undefined
            : { handshakeTimeoutMs: opts.acpHandshakeTimeoutMs },
        );
        registerAcpWork(session.id, acpClient);
      }
    }
  } catch (error) {
    getAcpWork(session.id)?.close();
    unregisterAcpWork(session.id);
    terminatePids(pids);
    pidsBySession.delete(session.id);
    stdinBySession.delete(session.id);
    throw error;
  }
}

async function pumpProcessStream(
  stream: ReadableStream<Uint8Array> | null | undefined,
  sessionId: string,
  channel: ProcessChannel,
  logs: SessionLogStore,
  onText?: (text: string) => void,
): Promise<void> {
  if (!stream) return;
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  const emit = (text: string) => {
    if (!text) return;
    onText?.(text);
    logs.append(sessionId, {
      stream: "process",
      channel,
      category: "service",
      text,
    });
  };
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value?.byteLength) continue;
      emit(decoder.decode(value, { stream: true }));
    }
    emit(decoder.decode());
  } catch {
    /* process exited / stream closed */
  }
}

export async function stopSessionServices(
  session: SessionRecord,
): Promise<void> {
  getAcpWork(session.id)?.close();
  unregisterAcpWork(session.id);
  const pids = pidsBySession.get(session.id);
  if (!pids) return;
  pidsBySession.delete(session.id);
  stdinBySession.delete(session.id);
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
