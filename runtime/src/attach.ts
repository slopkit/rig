/**
 * Host-side PTY attach for the `nix` backend (and future guests).
 * Uses Bun's native PTY (`Bun.spawn({ terminal })`) and relays bytes over WebSocket.
 *
 * Env comes from (in order):
 * - `RIG_ATTACH_SHELL` / `RIG_ATTACH_PATH` (or `KIT_ATTACH_*`) overrides
 * - `.agent/runtime.json` from materialize (`path` = union of layer packages)
 * - fallback shell `/bin/bash` with host PATH
 */
import { join } from "node:path";
import { loadAgentSecretsSync } from "../../rig/src/lib/session-secrets.ts";
import type { SessionRecord } from "./backends/types.ts";
import { bwrapEnterArgs } from "./bwrap.ts";
import { bytesToUtf8 } from "./bytes.ts";

type WsLike = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data?: { id?: string; params?: { id?: string } };
};

type PtyProc = ReturnType<typeof Bun.spawn>;

const procs = new Map<string, PtyProc>();
const ready = new Map<string, boolean>();

function connKey(ws: WsLike): string {
  return ws.data?.id ?? ws.data?.params?.id ?? "unknown";
}

export type AttachRuntime = {
  shell: string;
  pathPrefix: string | null;
};

async function readRuntimeJson(workspaceRoot: string): Promise<{ path?: string }> {
  const runtimePath = join(workspaceRoot, ".agent", "runtime.json");
  const file = Bun.file(runtimePath);
  if (!(await file.exists())) return {};
  try {
    return JSON.parse(await file.text()) as { path?: string };
  } catch {
    return {};
  }
}

export async function resolveAttachRuntime(
  workspaceRoot = process.cwd(),
): Promise<AttachRuntime> {
  const fromEnvPath =
    (process.env.RIG_ATTACH_PATH || process.env.KIT_ATTACH_PATH) &&
    (process.env.RIG_ATTACH_PATH || process.env.KIT_ATTACH_PATH)!.length > 0
      ? (process.env.RIG_ATTACH_PATH || process.env.KIT_ATTACH_PATH)!
      : null;
  const runtime = await readRuntimeJson(workspaceRoot);
  const pathPrefix =
    fromEnvPath ??
    (typeof runtime.path === "string" && runtime.path.length > 0 ? runtime.path : null);

  const attachShell = process.env.RIG_ATTACH_SHELL || process.env.KIT_ATTACH_SHELL;
  if (attachShell && attachShell.length > 0) {
    return { shell: attachShell, pathPrefix };
  }

  if (pathPrefix) {
    const bash = join(pathPrefix, "bash");
    if (await Bun.file(bash).exists()) return { shell: bash, pathPrefix };
  }

  return { shell: "/bin/bash", pathPrefix };
}

/** @deprecated Prefer resolveAttachRuntime — kept for callers that only need the binary. */
export async function resolveAttachShell(workspaceRoot = process.cwd()): Promise<string> {
  return (await resolveAttachRuntime(workspaceRoot)).shell;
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
      ? "Open websocketPath with ?access_token=<RIG_RUNTIME_TOKEN> (or Authorization on HTTP upgrade). " +
        "nix backend: host PTY shell; firecracker: guest PTY (when VMM is wired). " +
        (baseUrl ? `Base: ${baseUrl}` : "")
      : `Attach unavailable while session status is '${session.status}'`,
  };
}

function sendText(ws: WsLike, text: string | Uint8Array): void {
  const payload = typeof text === "string" ? text : bytesToUtf8(text);
  ws.send(payload);
}

/** Spawn an interactive shell in a Bun-native PTY, pipe to the websocket. */
export async function openAttachPty(
  ws: WsLike,
  session: SessionRecord,
  workspaceRoot = process.cwd(),
): Promise<void> {
  if (
    session.status === "stopped" ||
    session.status === "suspended" ||
    session.status === "failed" ||
    session.status === "creating"
  ) {
    sendText(
      ws,
      `\r\n[rig-runtime] refuse attach: session status is '${session.status}'\r\n`,
    );
    try {
      ws.close(1008, `session ${session.status}`);
    } catch {
      /* */
    }
    return;
  }

  const key = connKey(ws);
  const { shell, pathPrefix } = await resolveAttachRuntime(workspaceRoot);
  const pathEnv = pathPrefix
    ? `${pathPrefix}:${process.env.PATH ?? "/usr/bin:/bin"}`
    : process.env.PATH;

  sendText(
    ws,
    `\r\n[rig-runtime] attach ${session.name ?? session.id} ` +
      `(agent=${session.agent} backend=${session.backend} shell=${shell}` +
      (pathPrefix ? ` path=${pathPrefix}` : "") +
      `)\r\n`,
  );

  const shellArgs = [shell, "--noprofile", "--norc", "-i"];
  let secretEnv: Record<string, string> = {};
  try {
    secretEnv = loadAgentSecretsSync(workspaceRoot, session.agent).values;
  } catch {
    secretEnv = {};
  }
  const sessionEnv = {
    SHELL: shell,
    PS1: "rig> ",
    RIG_SESSION_ID: session.id,
    RIG_SESSION_NAME: session.name ?? "",
    RIG_AGENT: session.agent,
    KIT_SESSION_ID: session.id,
    KIT_SESSION_NAME: session.name ?? "",
    KIT_AGENT: session.agent,
    TERM: process.env.TERM || "xterm-256color",
    PAGER: "cat",
    GIT_PAGER: "cat",
    ...(pathEnv ? { PATH: pathEnv } : {}),
    ...secretEnv,
  };

  const command = session.fs
    ? bwrapEnterArgs({
        rootStorePath: session.fs.rootStorePath,
        homeDir: session.fs.homeDir,
        workdirHostPath: session.fs.workdirHostPath,
        command: shellArgs,
        clearEnv: true,
        env: {
          SHELL: shell,
          PS1: "rig> ",
          RIG_SESSION_ID: session.id,
          RIG_SESSION_NAME: session.name ?? "",
          RIG_AGENT: session.agent,
          KIT_SESSION_ID: session.id,
          KIT_SESSION_NAME: session.name ?? "",
          KIT_AGENT: session.agent,
          PAGER: "cat",
          GIT_PAGER: "cat",
          ...secretEnv,
        },
      })
    : shellArgs;

  const useNativePty = process.env.RIG_ATTACH_NO_TERMINAL !== "1" && process.env.KIT_ATTACH_NO_TERMINAL !== "1";
  const proc = Bun.spawn(command, {
    ...(useNativePty
      ? {
          terminal: {
            cols: 80,
            rows: 24,
            data(_term: unknown, chunk: Uint8Array) {
              try {
                sendText(ws, chunk);
              } catch {
                /* closed */
              }
            },
          },
        }
      : {
          stdin: "pipe" as const,
          stdout: "pipe" as const,
          stderr: "pipe" as const,
        }),
    env: session.fs
      ? {
          ...process.env,
          ...sessionEnv,
        }
      : sessionEnv,
  });
  procs.set(key, proc);
  ready.set(key, true);
  sendText(ws, "[rig-runtime] pty ready\r\n");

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
  const stdoutDone = useNativePty ? Promise.resolve() : pump(proc.stdout);
  const stderrDone = useNativePty ? Promise.resolve() : pump(proc.stderr);

  void proc.exited.then(async (code) => {
    await Promise.all([stdoutDone, stderrDone]);
    try {
      sendText(ws, `\r\n[rig-runtime] shell exited (${code})\r\n`);
      ws.close(1000, "shell exited");
    } catch {
      /* already closed */
    } finally {
      procs.delete(key);
      ready.delete(key);
    }
  });
}

function spawnTerminal(proc: PtyProc): {
  write: (data: string | Uint8Array) => unknown;
  close?: () => void;
} | undefined {
  return (
    proc as {
      terminal?: { write: (data: string | Uint8Array) => unknown; close?: () => void };
    }
  ).terminal;
}

export function writeAttachPty(
  ws: WsLike,
  message: string | Buffer | ArrayBuffer | Uint8Array | unknown,
): void {
  const key = connKey(ws);
  const proc = procs.get(key);
  if (!proc || !ready.get(key)) return;

  const data = bytesToUtf8(message);
  const term = spawnTerminal(proc);
  if (term) {
    term.write(data);
    return;
  }
  if (!proc.stdin) return;
  proc.stdin.write(data);
  const sink = proc.stdin as { flush?: () => number | void };
  sink.flush?.();
}

export function closeAttachPty(ws: WsLike): void {
  const key = connKey(ws);
  const proc = procs.get(key);
  if (!proc) return;
  try {
    spawnTerminal(proc)?.close?.();
  } catch {
    /* */
  }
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
