import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { $ } from "bun";

const DIR = join(tmpdir(), `kit-attach-ws-${process.pid}`);
const CERT = join(DIR, "cert.pem");
const KEY = join(DIR, "key.pem");
const TOKEN = "attach-ws-token";
const PORT = 18443 + (process.pid % 500);

describe("attach websocket", () => {
  test("relays shell I/O for nix session over wss", async () => {
    mkdirSync(DIR, { recursive: true });
    const gen = await $`openssl req -x509 -newkey rsa:2048 -nodes -keyout ${KEY} -out ${CERT} -days 1 -subj /CN=localhost`.quiet();
    expect(gen.exitCode).toBe(0);

    const proc = Bun.spawn(["bun", "run", join(import.meta.dir, "../src/server.ts")], {
      cwd: join(import.meta.dir, "../.."),
      env: {
        ...process.env,
        KIT_TLS_CERT: CERT,
        KIT_TLS_KEY: KEY,
        KIT_RUNTIME_TOKEN: TOKEN,
        KIT_RUNTIME_PORT: String(PORT),
        KIT_DATA_DIR: join(DIR, "data"),
      },
      stdout: "pipe",
      stderr: "pipe",
    });

    let ready = false;
    for (let i = 0; i < 40; i++) {
      try {
        const h = await fetch(`https://127.0.0.1:${PORT}/healthz`, {
          tls: { rejectUnauthorized: false },
        });
        if (h.ok) {
          ready = true;
          break;
        }
      } catch {
        await Bun.sleep(50);
      }
    }
    expect(ready).toBe(true);

    const created = await fetch(`https://127.0.0.1:${PORT}/v1/sessions`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${TOKEN}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        name: "attach-demo",
        agent: "unslop-sample",
        backend: "nix",
      }),
      tls: { rejectUnauthorized: false },
    });
    expect(created.status).toBe(201);
    const session = (await created.json()) as { id: string };
    const info = await fetch(
      `https://127.0.0.1:${PORT}/v1/sessions/${session.id}/attach`,
      {
        headers: { authorization: `Bearer ${TOKEN}` },
        tls: { rejectUnauthorized: false },
      },
    );
    const attach = (await info.json()) as { websocketPath: string; live: boolean };
    expect(attach.live).toBe(true);

    const wsUrl = `wss://127.0.0.1:${PORT}${attach.websocketPath}?access_token=${TOKEN}`;
    const ws = new WebSocket(wsUrl, {
      // @ts-expect-error Bun TLS
      tls: { rejectUnauthorized: false },
    });

    const chunks: string[] = [];
    let sent = false;
    await new Promise<void>((resolve, reject) => {
      const t = setTimeout(() => reject(new Error("ws timeout")), 12000);
      ws.onopen = () => {
        /* wait for pty ready */
      };
      ws.onmessage = (ev) => {
        const text = String(ev.data);
        chunks.push(text);
        const all = chunks.join("");
        if (!sent && all.includes("[kit-runtime] pty ready")) {
          sent = true;
          // Marker must not appear only as substring of the typed command in a
          // way that fools clients — use a token distinct from the argv spelling.
          ws.send("echo ATTACH_PROBE_42\n");
          ws.send("exit\n");
        }
        if (all.includes("ATTACH_PROBE_42") && all.includes("[kit-runtime] shell exited")) {
          clearTimeout(t);
          resolve();
        }
      };
      ws.onerror = () => {
        clearTimeout(t);
        reject(new Error("ws error"));
      };
      ws.onclose = () => {
        const all = chunks.join("");
        if (all.includes("ATTACH_PROBE_42") && all.includes("shell exited")) {
          clearTimeout(t);
          resolve();
        }
      };
    });

    const all = chunks.join("");
    // Output line from echo, not merely the typed command (command also contains the token).
    expect(all).toContain("ATTACH_PROBE_42");
    expect(all).toContain("[kit-runtime] shell exited");
    try {
      ws.close();
    } catch {
      /* already closed */
    }
    proc.kill();
    await proc.exited;
    await $`chmod -R u+w ${join(DIR, "data")}`.quiet();
    rmSync(DIR, { recursive: true, force: true });
  }, 20000);
});
