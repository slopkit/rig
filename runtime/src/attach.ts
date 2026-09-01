/**
 * Host-side PTY attach for the `nix` backend (and future guests).
 * Uses `script` to allocate a real PTY and relays bytes over WebSocket.
 *
 * Env comes from (in order):
 * - `KIT_ATTACH_SHELL` / `KIT_ATTACH_PATH` overrides
 * - `.agent/runtime.json` from materialize (`path` = union of layer packages)
 * - fallback shell `/bin/bash` with host PATH
 */
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { loadAgentSecretsSync } from "../../kit/src/lib/session-secrets.ts";
import type { SessionRecord } from "./backends/types.ts";
import { bwrapEnterArgs } from "./bwrap.ts";

type WsLike = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data?: { id?: string; params?: { id?: string } };
};

type PtyProc = ReturnType<typeof Bun.spawn>;

/** Key by Elysia connection id when available (WeakMap breaks across wrapped ws refs). */
const procs = new Map<string, PtyProc>();
const ready = new Map<string, boolean>();

function connKey(ws: WsLike): string {
  return ws.data?.id ?? ws.data?.params?.id ?? "unknown";
}

export type AttachRuntime = {
  /** Absolute path to interactive shell binary. */
  shell: string;
  /** Prepended to PATH (materialized layer packages bin). */
  pathPrefix: string | null;
};

function readRuntimeJson(workspaceRoot: string): { path?: string } {
  const runtimePath = join(workspaceRoot, ".agent", "runtime.json");
  if (!existsSync(runtimePath)) return {};
  try {
    return JSON.parse(readFileSync(runtimePath, "utf8")) as { path?: string };
  } catch {
    return {};
  }
}

/** Resolve attach shell + PATH prefix from env or agent materialize output. */
export function resolveAttachRuntime(workspaceRoot = process.cwd()): AttachRuntime {
  const fromEnvPath =
    process.env.KIT_ATTACH_PATH && process.env.KIT_ATTACH_PATH.length > 0
      ? process.env.KIT_ATTACH_PATH
      : null;
  const runtime = readRuntimeJson(workspaceRoot);
  const pathPrefix =
    fromEnvPath ??
    (typeof runtime.path === "string" && runtime.path.length > 0 ? runtime.path : null);

  if (process.env.KIT_ATTACH_SHELL && process.env.KIT_ATTACH_SHELL.length > 0) {
    return { shell: process.env.KIT_ATTACH_SHELL, pathPrefix };
  }

  if (pathPrefix) {
    const bash = join(pathPrefix, "bash");
    if (existsSync(bash)) return { shell: bash, pathPrefix };
  }

  return { shell: "/bin/bash", pathPrefix };
}

/** @deprecated Prefer resolveAttachRuntime — kept for callers that only need the binary. */
export function resolveAttachShell(workspaceRoot = process.cwd()): string {
  return resolveAttachRuntime(workspaceRoot).shell;
}

export function attachInfo(
  session: SessionRecord,
  baseUrl?: string,
): {
  mode: "tty";
  status: string;
  sessionId: string;
  name?: string;
  websocketPath: string;
  live: boolean;
  note: string;
} {
  const live = session.status === "running" || session.status === "idle";
  return {
    mode: "tty",
    status: session.status,
    sessionId: session.id,
    name: session.name,
    websocketPath: `/v1/sessions/${session.id}/attach/ws`,
    live,
    note: live
      ? "Open websocketPath with ?access_token=<KIT_RUNTIME_TOKEN> (or Authorization on HTTP upgrade). " +
        "nix backend: host PTY shell; firecracker: guest PTY (when VMM is wired). " +
        (baseUrl ? `Base: ${baseUrl}` : "")
      : `Attach unavailable while session status is '${session.status}'`,
  };
}

function sendText(ws: WsLike, text: string | Uint8Array): void {
  const payload =
    typeof text === "string" ? text : Buffer.from(text).toString("utf8");
  ws.send(payload);
}

/** Spawn an interactive shell in a PTY via `script`, pipe to the websocket. */
export function openAttachPty(
  ws: WsLike,
  session: SessionRecord,
  workspaceRoot = process.cwd(),
): void {
  if (session.status === "stopped" || session.status === "suspended" || session.status === "failed") {
    sendText(
      ws,
      `\r\n[kit-runtime] refuse attach: session status is '${session.status}'\r\n`,
    );
    try {
      ws.close(1008, `session ${session.status}`);
    } catch {
      /* */
    }
    return;
  }

  const key = connKey(ws);
  const { shell, pathPrefix } = resolveAttachRuntime(workspaceRoot);
  const pathEnv = pathPrefix
    ? `${pathPrefix}:${process.env.PATH ?? "/usr/bin:/bin"}`
    : process.env.PATH;

  sendText(
    ws,
    `\r\n[kit-runtime] attach ${session.name ?? session.id} ` +
      `(agent=${session.agent} backend=${session.backend} shell=${shell}` +
      (pathPrefix ? ` path=${pathPrefix}` : "") +
      `)\r\n`,
  );

  // `script -c` runs `$SHELL -c <cmd>`. Set SHELL in the spawned environment
  // so fish/nu/zsh login shells are not used to parse the bootstrap.
  const interactiveShell = [
    "script",
    "-qfc",
    'exec "$SHELL" --noprofile --norc -i',
    "/dev/null",
  ];
  let secretEnv: Record<string, string> = {};
  try {
    secretEnv = loadAgentSecretsSync(workspaceRoot, session.agent).values;
  } catch {
    secretEnv = {};
  }
  const command = session.fs
    ? bwrapEnterArgs({
        rootStorePath: session.fs.rootStorePath,
        homeDir: session.fs.homeDir,
        workdirHostPath: session.fs.workdirHostPath,
        command: interactiveShell,
        clearEnv: true,
        env: {
          SHELL: "/bin/bash",
          PS1: "kit> ",
          KIT_SESSION_ID: session.id,
          KIT_SESSION_NAME: session.name ?? "",
          KIT_AGENT: session.agent,
          PAGER: "cat",
          GIT_PAGER: "cat",
          ...secretEnv,
        },
      })
    : [
        "env",
        `SHELL=${shell}`,
        `PATH=${pathEnv}`,
        "PS1=kit> ",
        `KIT_SESSION_ID=${session.id}`,
        `KIT_SESSION_NAME=${session.name ?? ""}`,
        `KIT_AGENT=${session.agent}`,
        `TERM=${process.env.TERM || "xterm-256color"}`,
        "PAGER=cat",
        "GIT_PAGER=cat",
        ...interactiveShell,
      ];
  const proc = Bun.spawn(command, {
    stdin: "pipe",
    stdout: "pipe",
    stderr: "ignore",
    env: {
      ...process.env,
      SHELL: shell,
      PS1: "kit> ",
      KIT_SESSION_ID: session.id,
      KIT_SESSION_NAME: session.name ?? "",
      KIT_AGENT: session.agent,
      TERM: process.env.TERM || "xterm-256color",
      PAGER: "cat",
      GIT_PAGER: "cat",
      ...(pathEnv ? { PATH: pathEnv } : {}),
    },
  });
  procs.set(key, proc);
  ready.set(key, true);
  sendText(ws, "[kit-runtime] pty ready\r\n");

  const pump = async (stream: ReadableStream<Uint8Array> | null) => {
    if (!stream) return;
    const reader = stream.getReader();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value?.byteLength) {
          try {
            sendText(ws, value);
          } catch {
            break;
          }
        }
      }
    } catch {
      /* closed */
    }
  };
  void pump(proc.stdout);

  void proc.exited.then((code) => {
    try {
      sendText(ws, `\r\n[kit-runtime] shell exited (${code})\r\n`);
      ws.close(1000, "shell exited");
    } catch {
      /* already closed */
    } finally {
      procs.delete(key);
      ready.delete(key);
    }
  });
}

export function writeAttachPty(
  ws: WsLike,
  message: string | Buffer | ArrayBuffer | Uint8Array | unknown,
): void {
  const key = connKey(ws);
  const proc = procs.get(key);
  if (!proc?.stdin || !ready.get(key)) return;

  let data: string;
  if (typeof message === "string") data = message;
  else if (message instanceof Buffer) data = message.toString("utf8");
  else if (message instanceof Uint8Array) data = Buffer.from(message).toString("utf8");
  else if (message instanceof ArrayBuffer) data = Buffer.from(message).toString("utf8");
  else if (message && typeof message === "object") {
    data = JSON.stringify(message);
  } else data = String(message ?? "");

  proc.stdin.write(data);
  const sink = proc.stdin as { flush?: () => number | void };
  sink.flush?.();
}

export function closeAttachPty(ws: WsLike): void {
  const key = connKey(ws);
  const proc = procs.get(key);
  if (!proc) return;
  try {
    proc.stdin?.end();
  } catch {
    /* */
  }
  try {
    proc.kill();
  } catch {
    /* */
  }
  procs.delete(key);
  ready.delete(key);
}

export type AttachSocketData = {
  sessionId: string;
};
