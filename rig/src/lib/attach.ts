/**
 * Interactive (or scripted) attach to a runtime session PTY over WebSocket.
 */
import { wireAttachResize } from "./attach-resize.ts";
import { bytesToUtf8 } from "./bytes.ts";
import { runtimeFromEnv, type RuntimeClient } from "./runtime-client.ts";

export type AttachOptions = {
  scriptLines?: string[];
  timeoutMs?: number;
  client?: RuntimeClient;
  /** `shell` opens the session bash PTY; default is the agent process. */
  surface?: "attach" | "shell";
  /** Real SecretSpec values, no LD_PRELOAD (`rig shell --raw-secrets`). */
  rawSecrets?: boolean;
};

export async function attachSession(
  idOrName: string,
  opts: AttachOptions = {},
): Promise<{ output: string }> {
  const client = opts.client ?? runtimeFromEnv();
  const surface = opts.surface ?? "attach";
  const info =
    surface === "shell"
      ? await client.shellInfo(idOrName)
      : await client.attachInfo(idOrName);
  if (!info.live) {
    throw new Error(
      `cannot ${surface}: session status is '${info.status}' (${surface} requires running or idle)`,
    );
  }
  const url = client.attachWsUrl(
    info.sessionId,
    info.websocketPath,
    surface === "shell" && opts.rawSecrets ? { raw_secrets: "1" } : {},
  );

  const ws = new WebSocket(url, {
    // @ts-expect-error Bun TLS
    tls: client.insecureTls ? { rejectUnauthorized: false } : undefined,
  });

  const interactive = process.stdin.isTTY && !opts.scriptLines;
  let output = "";
  let scriptStarted = false;
  let settled = false;
  let stopResize: (() => void) | undefined;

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
        stopResize = wireAttachResize((data) => {
          try {
            ws.send(data);
          } catch {
            /* */
          }
        });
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
    };

    ws.onmessage = (ev) => {
      const chunk = bytesToUtf8(ev.data);
      output += chunk;
      if (!opts.scriptLines) {
        process.stdout.write(chunk);
      }

      if (opts.scriptLines && output.includes("[rig-runtime] pty ready")) {
        startScript();
      }

      // Only complete on real shell teardown — never on echoed command text.
      if (opts.scriptLines && output.includes("[rig-runtime] shell exited")) {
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
        stopResize?.();
        stopResize = undefined;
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
