/**
 * Session attach and shell over WebSocket.
 *
 * `openAttachPty` relays the agent process stdin/stdout (process log ring
 * for HTTP harnesses). `openShellPty` spawns an interactive bash PTY.
 *
 * Shell env comes from (in order):
 * - `RIG_ATTACH_SHELL` / `RIG_ATTACH_PATH` (or `KIT_ATTACH_*`) overrides
 * - `.agent/runtime.json` from materialize (`path` = union of layer packages)
 * - fallback shell `/bin/bash` with host PATH
 */
import { join } from "node:path";
import { loadSessionSecrets } from "../../rig/src/lib/session-secrets.ts";
import type { SessionRecord } from "./backends/types.ts";
import { parseAttachResize, type AttachResize } from "./attach-resize.ts";
import { bwrapEnterArgs } from "./bwrap.ts";
import { applySecretGuard } from "./secret-guard.ts";
import { bytesToUtf8 } from "./bytes.ts";
import { getSessionLogStore } from "./session-logs.ts";
import { sessionHasAgentProcess, writeAgentStdin } from "./session-services.ts";

const encoder = new TextEncoder();

export type AttachSink = {
  write: (data: string | Uint8Array) => void;
  flush: () => void;
};

export type AttachSinkOpts = {
  /** Hold small PTY reads so one keystroke is one WS frame. */
  delayMs?: number;
  /** Flush once buffered output reaches this size. */
  maxBytes?: number;
};

const DEFAULT_FLUSH_MS = 16;
const DEFAULT_FLUSH_BYTES = 16 * 1024;

function toBytes(data: string | Uint8Array): Uint8Array {
  return typeof data === "string" ? encoder.encode(data) : data;
}

function concatBytes(chunks: Uint8Array[], total: number): Uint8Array {
  if (chunks.length === 1) return chunks[0]!;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

/** Batch PTY bytes so remote attach does not pay one TLS frame per read. */
export function createAttachSink(
  send: (data: Uint8Array) => void,
  opts: AttachSinkOpts = {},
): AttachSink {
  const delayMs = opts.delayMs ?? DEFAULT_FLUSH_MS;
  const maxBytes = opts.maxBytes ?? DEFAULT_FLUSH_BYTES;
  const chunks: Uint8Array[] = [];
  let bytes = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const flush = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    if (bytes === 0) return;
    const payload = concatBytes(chunks, bytes);
    chunks.length = 0;
    bytes = 0;
    // ElysiaWS.send JSON.stringifies non-Buffer objects, including Uint8Array.
    send(Buffer.isBuffer(payload) ? payload : Buffer.from(payload));
  };

  return {
    write(data) {
      const chunk = toBytes(data);
      if (chunk.byteLength === 0) return;
      chunks.push(chunk.slice());
      bytes += chunk.byteLength;
      if (bytes >= maxBytes) {
        flush();
        return;
      }
      if (timer === null) timer = setTimeout(flush, delayMs);
    },
    flush,
  };
}

type WsLike = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data?: { id?: string; params?: { id?: string } };
};

type PtyProc = ReturnType<typeof Bun.spawn>;

const procs = new Map<string, PtyProc>();
const ready = new Map<string, boolean>();
const pendingSize = new Map<string, AttachResize>();
const attachUnsub = new Map<string, () => void>();
const attachSinks = new Map<string, AttachSink>();
const attachSessionByConn = new Map<string, string>();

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
        "Relays the agent process stdin/stdout (HTTP harnesses: process logs). " +
        (baseUrl ? `Base: ${baseUrl}` : "")
      : `Attach unavailable while session status is '${session.status}'`,
  };
}

export function shellInfo(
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
    websocketPath: `/v1/sessions/${session.id}/shell/ws`,
    live,
    note: live
      ? "Open websocketPath with ?access_token=<RIG_RUNTIME_TOKEN> (or Authorization on HTTP upgrade). " +
        "nix backend: host PTY shell; firecracker: guest PTY (when VMM is wired). " +
        (baseUrl ? `Base: ${baseUrl}` : "")
      : `Shell unavailable while session status is '${session.status}'`,
  };
}

function sendText(ws: WsLike, text: string | Uint8Array): void {
  ws.send(typeof text === "string" ? text : toBytes(text));
}

function attachBytes(
  message: string | Buffer | ArrayBuffer | Uint8Array | unknown,
): Uint8Array {
  if (typeof message === "string") return encoder.encode(message);
  if (message instanceof ArrayBuffer) return new Uint8Array(message);
  if (ArrayBuffer.isView(message)) {
    return new Uint8Array(message.buffer, message.byteOffset, message.byteLength);
  }
  return encoder.encode(bytesToUtf8(message));
}

function refuseSessionSocket(
  ws: WsLike,
  kind: "attach" | "shell",
  reason: string,
  code = 1008,
): void {
  sendText(ws, `\r\n[rig-runtime] refuse ${kind}: ${reason}\r\n`);
  try {
    ws.close(code, reason);
  } catch {
    /* */
  }
}

/** Relay stdin/stdout of the session's agent process (logs for HTTP harnesses). */
export async function openAttachPty(
  ws: WsLike,
  session: SessionRecord,
  _workspaceRoot = process.cwd(),
): Promise<void> {
  if (
    session.status === "stopped" ||
    session.status === "suspended" ||
    session.status === "failed" ||
    session.status === "creating"
  ) {
    refuseSessionSocket(ws, "attach", `session status is '${session.status}'`);
    return;
  }

  if (!sessionHasAgentProcess(session.id)) {
    refuseSessionSocket(ws, "attach", "no agent process");
    return;
  }

  const key = connKey(ws);
  const logs = getSessionLogStore();
  const sink = createAttachSink((payload) => {
    try {
      ws.send(payload);
    } catch {
      /* closed */
    }
  });
  attachSinks.set(key, sink);
  for (const frame of logs.backlog(session.id, "process")) {
    sink.write(frame.text);
  }
  sink.flush();
  const unsub = logs.subscribe(session.id, (frame) => {
    if (frame.stream !== "process") return;
    sink.write(frame.text);
  });
  attachUnsub.set(key, unsub);
  attachSessionByConn.set(key, session.id);
  sink.write("[rig-runtime] attach ready\r\n");
  sink.flush();
}

/** Spawn an interactive shell in a Bun-native PTY, pipe to the websocket. */
export async function openShellPty(
  ws: WsLike,
  session: SessionRecord,
  workspaceRoot = process.cwd(),
  rawSecrets = false,
): Promise<void> {
  if (
    session.status === "stopped" ||
    session.status === "suspended" ||
    session.status === "failed" ||
    session.status === "creating"
  ) {
    refuseSessionSocket(ws, "shell", `session status is '${session.status}'`);
    return;
  }

  const key = connKey(ws);
  const { shell, pathPrefix } = await resolveAttachRuntime(workspaceRoot);
  const pathEnv = pathPrefix
    ? `${pathPrefix}:${process.env.PATH ?? "/usr/bin:/bin"}`
    : process.env.PATH;

  sendText(
    ws,
    `\r\n[rig-runtime] shell ${session.name ?? session.id} ` +
      `(agent=${session.agent} backend=${session.backend} shell=${shell}` +
      (pathPrefix ? ` path=${pathPrefix}` : "") +
      `)\r\n`,
  );

  const shellArgs = [shell, "--noprofile", "--norc", "-i"];
  let secretEnv: Record<string, string> = {};
  try {
    secretEnv = loadSessionSecrets(
      workspaceRoot,
      session.agent,
      session.fs?.homeDir,
    ).values;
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
  const bwrapEnv = {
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
  };
  const guard = session.fs
    ? await applySecretGuard({
        sessionId: session.id,
        homeDir: session.fs.homeDir,
        rootStorePath: session.fs.rootStorePath,
        processId: "shell",
        env: bwrapEnv,
        raw: rawSecrets,
      })
    : { env: bwrapEnv, extraArgs: [] as string[] };

  const command = session.fs
    ? bwrapEnterArgs({
        rootStorePath: session.fs.rootStorePath,
        homeDir: session.fs.homeDir,
        workdirHostPath: session.fs.workdirHostPath,
        command: shellArgs,
        clearEnv: true,
        env: guard.env,
        extraArgs: guard.extraArgs,
      })
    : shellArgs;

  const useNativePty = process.env.RIG_ATTACH_NO_TERMINAL !== "1" && process.env.KIT_ATTACH_NO_TERMINAL !== "1";
  const sink = createAttachSink((payload) => {
    try {
      ws.send(payload);
    } catch {
      /* closed */
    }
  });
  const size = pendingSize.get(key) ?? { cols: 80, rows: 24 };
  pendingSize.delete(key);
  const proc = Bun.spawn(command, {
    ...(useNativePty
      ? {
          terminal: {
            cols: size.cols,
            rows: size.rows,
            data(_term: unknown, chunk: Uint8Array) {
              sink.write(chunk);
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
  sink.write("[rig-runtime] pty ready\r\n");

  const pump = async (stream: ReadableStream<Uint8Array> | null) => {
    if (!stream) return;
    const reader = stream.getReader();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value?.byteLength) sink.write(value);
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
      sink.write(`\r\n[rig-runtime] shell exited (${code})\r\n`);
      sink.flush();
      ws.close(1000, "shell exited");
    } catch {
      /* already closed */
    } finally {
      procs.delete(key);
      ready.delete(key);
      pendingSize.delete(key);
    }
  });
}

function spawnTerminal(proc: PtyProc): {
  write: (data: string | Uint8Array) => unknown;
  resize?: (cols: number, rows: number) => void;
  close?: () => void;
} | undefined {
  return (
    proc as {
      terminal?: {
        write: (data: string | Uint8Array) => unknown;
        resize?: (cols: number, rows: number) => void;
        close?: () => void;
      };
    }
  ).terminal;
}

function applyAttachResize(key: string, size: AttachResize): void {
  const proc = procs.get(key);
  const term = proc ? spawnTerminal(proc) : undefined;
  if (term?.resize) {
    term.resize(size.cols, size.rows);
    pendingSize.delete(key);
    return;
  }
  pendingSize.set(key, size);
}

export function writeShellPty(
  ws: WsLike,
  message: string | Buffer | ArrayBuffer | Uint8Array | unknown,
): void {
  const key = connKey(ws);
  const size = parseAttachResize(message);
  if (size) {
    applyAttachResize(key, size);
    return;
  }
  const proc = procs.get(key);
  if (!proc || !ready.get(key)) return;

  const data = attachBytes(message);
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

export function writeAttachPty(
  ws: WsLike,
  message: string | Buffer | ArrayBuffer | Uint8Array | unknown,
): void {
  if (parseAttachResize(message)) return;
  const sessionId = attachSessionByConn.get(connKey(ws));
  if (!sessionId) return;
  writeAgentStdin(sessionId, attachBytes(message));
}

export function closeShellPty(ws: WsLike): void {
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
  pendingSize.delete(key);
}

export function closeAttachPty(ws: WsLike): void {
  const key = connKey(ws);
  attachUnsub.get(key)?.();
  attachUnsub.delete(key);
  attachSessionByConn.delete(key);
  const sink = attachSinks.get(key);
  if (sink) {
    sink.flush();
    attachSinks.delete(key);
  }
}

export type AttachSocketData = {
  sessionId: string;
};
