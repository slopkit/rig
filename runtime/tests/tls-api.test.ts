import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { $ } from "bun";

const DIR = join(tmpdir(), `kit-runtime-tls-${process.pid}`);
const CERT = join(DIR, "cert.pem");
const KEY = join(DIR, "key.pem");
const TOKEN = "test-token-tls";
const PORT = 17443 + (process.pid % 1000);

describe("runtime TLS API", () => {
  test("HTTPS create session + by-name + acp + attach", async () => {
    mkdirSync(DIR, { recursive: true });
    const gen = await $`openssl req -x509 -newkey rsa:2048 -nodes -keyout ${KEY} -out ${CERT} -days 1 -subj /CN=localhost`.quiet();
    expect(gen.exitCode).toBe(0);

    const proc = Bun.spawn(
      ["bun", "run", join(import.meta.dir, "../src/server.ts")],
      {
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
      },
    );

    // Wait for listen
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

    const headers = {
      authorization: `Bearer ${TOKEN}`,
      "content-type": "application/json",
    };

    const created = await fetch(`https://127.0.0.1:${PORT}/v1/sessions`, {
      method: "POST",
      headers,
      body: JSON.stringify({
        name: "tls-smoke",
        agent: "unslop-sample",
        backend: "nix",
        work: { prompt: "hello" },
      }),
      tls: { rejectUnauthorized: false },
    });
    expect(created.status).toBe(201);
    const session = (await created.json()) as {
      id: string;
      acpUrl: string;
      attachUrl: string;
    };
    expect(session.acpUrl).toContain("/acp");
    expect(session.attachUrl).toContain("/attach");

    const byName = await fetch(`https://127.0.0.1:${PORT}/v1/sessions/by-name/tls-smoke`, {
      headers,
      tls: { rejectUnauthorized: false },
    });
    expect(byName.status).toBe(200);

    const acp = await fetch(`https://127.0.0.1:${PORT}${session.acpUrl}`, {
      method: "POST",
      headers,
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {},
      }),
      tls: { rejectUnauthorized: false },
    });
    expect(acp.status).toBe(200);
    const acpBody = (await acp.json()) as { result?: { protocolVersion: number } };
    expect(acpBody.result?.protocolVersion).toBe(1);

    const attach = await fetch(`https://127.0.0.1:${PORT}${session.attachUrl}`, {
      headers,
      tls: { rejectUnauthorized: false },
    });
    expect(attach.status).toBe(200);
    const attachBody = (await attach.json()) as { mode: string; status: string };
    expect(attachBody.mode).toBe("tty");

    const unauth = await fetch(`https://127.0.0.1:${PORT}/v1/sessions`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ agent: "devops" }),
      tls: { rejectUnauthorized: false },
    });
    expect(unauth.status).toBe(401);

    proc.kill();
    await proc.exited;
    await $`chmod -R u+w ${join(DIR, "data")}`.quiet();
    rmSync(DIR, { recursive: true, force: true });
  }, 20000);
});
