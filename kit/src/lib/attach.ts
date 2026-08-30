/**
 * Interactive (or scripted) attach to a runtime session PTY over WebSocket.
 *
 * Script mode must NOT treat echoed input as success (e.g. matching KIT_ATTACH_OK
 * inside the typed command). Completion is shell-exited / websocket close only.
 */
import { runtimeFromEnv, type RuntimeClient } from "./runtime-client.ts";

export type AttachOptions = {
  /** If set, send these lines then exit (for tests / non-TTY). */
  scriptLines?: string[];
  /** Max ms to wait for script mode */
  timeoutMs?: number;
  client?: RuntimeClient;
};

export async function attachSession(
  idOrName: string,
  opts: AttachOptions = {},
): Promise<{ output: string }> {
  const client = opts.client ?? runtimeFromEnv();
  const info = await client.attachInfo(idOrName);
  if (!info.live) {
    throw new Error(
      `cannot attach: session status is '${info.status}' (attach requires running or idle)`,
    );
  }
  const url = client.attachWsUrl(info.sessionId, info.websocketPath);

  const ws = new WebSocket(url, {
    // @ts-expect-error Bun TLS
    tls: client.insecureTls ? { rejectUnauthorized: false } : undefined,
  });

  const interactive = process.stdin.isTTY && !opts.scriptLines;
  let output = "";
  let scriptStarted = false;
  let settled = false;

  const settle = (fn: () => void) => {
    if (settled) return;
    settled = true;
    fn();
  };

  await new Promise<void>((resolve, reject) => {
    const timeout = setTimeout(
      () => {
        try {
          ws.close();
        } catch {
          /* */
        }
        settle(() => {
          if (opts.scriptLines) reject(new Error("attach timed out"));
          else resolve();
        });
      },
      opts.timeoutMs ?? (opts.scriptLines ? 15000 : 24 * 60 * 60 * 1000),
    );

    const startScript = () => {
      if (!opts.scriptLines || scriptStarted) return;
      scriptStarted = true;
      for (const line of opts.scriptLines) {
        ws.send(line.endsWith("\n") ? line : `${line}\n`);
      }
    };

    ws.onopen = () => {
      if (interactive) {
        process.stdin.setRawMode?.(true);
        process.stdin.resume();
        process.stdin.on("data", (buf) => {
          try {
            ws.send(buf);
          } catch {
            /* */
          }
        });
      }
      // Script lines wait until "pty ready" so we do not race shell startup.
    };

    ws.onmessage = (ev) => {
      const chunk =
        typeof ev.data === "string"
          ? ev.data
          : Buffer.from(ev.data as ArrayBuffer).toString("utf8");
      output += chunk;
      if (!opts.scriptLines) {
        process.stdout.write(chunk);
      }

      if (opts.scriptLines && output.includes("[kit-runtime] pty ready")) {
        startScript();
      }

      // Only complete on real shell teardown — never on echoed command text.
      if (opts.scriptLines && output.includes("[kit-runtime] shell exited")) {
        clearTimeout(timeout);
        try {
          ws.close();
        } catch {
          /* */
        }
        settle(() => resolve());
      }
    };

    ws.onerror = () => {
      clearTimeout(timeout);
      settle(() => reject(new Error("attach websocket error")));
    };

    ws.onclose = () => {
      clearTimeout(timeout);
      if (interactive) {
        try {
          process.stdin.setRawMode?.(false);
        } catch {
          /* */
        }
        process.stdin.pause();
      }
      settle(() => resolve());
    };
  });

  return { output };
}
