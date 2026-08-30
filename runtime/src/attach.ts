/**
 * Host-side PTY attach for the `nix` backend (and future guests).
 * Uses `script` to allocate a real PTY and relays bytes over WebSocket.
 */
import type { ServerWebSocket } from "bun";
import type { SessionRecord } from "./backends/types.ts";

export type AttachSocketData = {
  sessionId: string;
  proc?: ReturnType<typeof Bun.spawn>;
  ready?: boolean;
};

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
  return {
    mode: "tty",
    status: session.status,
    sessionId: session.id,
    name: session.name,
    websocketPath: `/v1/sessions/${session.id}/attach/ws`,
    live: true,
    note:
      "Open websocketPath with ?access_token=<KIT_RUNTIME_TOKEN> (or Authorization on HTTP upgrade). " +
      "nix backend: host PTY shell; firecracker: guest PTY (when VMM is wired). " +
      (baseUrl ? `Base: ${baseUrl}` : ""),
  };
}

/** Spawn an interactive bash in a PTY via `script`, pipe to the websocket. */
export function openAttachPty(
  ws: ServerWebSocket<AttachSocketData>,
  session: SessionRecord,
): void {
  const banner =
    `\r\n[kit-runtime] attach ${session.name ?? session.id} ` +
    `(agent=${session.agent} backend=${session.backend})\r\n`;
  ws.send(banner);

  // Quiet typescript PTY wrapper; force line-buffered-ish bash without profiles.
  const proc = Bun.spawn(
    [
      "script",
      "-qfc",
      "export PS1='kit> '; exec bash --noprofile --norc -i",
      "/dev/null",
    ],
    {
      stdin: "pipe",
      stdout: "pipe",
      stderr: "pipe",
      env: {
        ...process.env,
        KIT_SESSION_ID: session.id,
        KIT_SESSION_NAME: session.name ?? "",
        KIT_AGENT: session.agent,
        TERM: process.env.TERM || "xterm-256color",
        // Avoid pager hangs
        PAGER: "cat",
        GIT_PAGER: "cat",
      },
    },
  );
  ws.data.proc = proc;
  ws.data.ready = true;
  // Signal client that stdin is live (do not put probe tokens in user commands).
  ws.send("[kit-runtime] pty ready\r\n");

  const pump = async (stream: ReadableStream<Uint8Array> | null) => {
    if (!stream) return;
    const reader = stream.getReader();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value?.byteLength) {
          try {
            ws.send(value);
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
  // Do not pump stderr — `script` mirrors the PTY on stdout; pumping both
  // duplicates every byte to the client.

  void proc.exited.then((code) => {
    try {
      ws.send(`\r\n[kit-runtime] shell exited (${code})\r\n`);
      ws.close(1000, "shell exited");
    } catch {
      /* already closed */
    }
  });
}

export function writeAttachPty(
  ws: ServerWebSocket<AttachSocketData>,
  message: string | Buffer | ArrayBuffer,
): void {
  const proc = ws.data.proc;
  if (!proc?.stdin || !ws.data.ready) return;
  let data: string;
  if (typeof message === "string") data = message;
  else if (message instanceof Buffer) data = message.toString("utf8");
  else data = Buffer.from(message).toString("utf8");
  proc.stdin.write(data);
  const sink = proc.stdin as { flush?: () => number | void };
  sink.flush?.();
}

export function closeAttachPty(ws: ServerWebSocket<AttachSocketData>): void {
  const proc = ws.data.proc;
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
  ws.data.proc = undefined;
  ws.data.ready = false;
}
