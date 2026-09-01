import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

const DIR = join(tmpdir(), `kit-runtime-plain-${process.pid}`);
const TOKEN = "test-token-plain";
const PORT = 18443 + (process.pid % 1000);

describe("runtime plaintext HTTP", () => {
  test("RIG_RUNTIME_PLAIN serves /healthz without TLS", async () => {
    mkdirSync(DIR, { recursive: true });

    const proc = Bun.spawn(
      ["bun", "run", join(import.meta.dir, "../src/server.ts")],
      {
        cwd: join(import.meta.dir, "../.."),
        env: {
          ...process.env,
          RIG_RUNTIME_PLAIN: "1",
          RIG_RUNTIME_TOKEN: TOKEN,
          RIG_RUNTIME_PORT: String(PORT),
          RIG_DATA_DIR: join(DIR, "data"),
        },
        stdout: "pipe",
        stderr: "pipe",
      },
    );

    let ready = false;
    for (let i = 0; i < 40; i++) {
      try {
        const h = await fetch(`http://127.0.0.1:${PORT}/healthz`);
        if (h.ok) {
          ready = true;
          break;
        }
      } catch {
        await Bun.sleep(50);
      }
    }
    expect(ready).toBe(true);

    const health = await fetch(`http://127.0.0.1:${PORT}/healthz`);
    expect(health.status).toBe(200);
    const body = (await health.json()) as { ok?: boolean; service?: string };
    expect(body.ok).toBe(true);
    expect(body.service).toBe("rig-runtime");

    const unauth = await fetch(`http://127.0.0.1:${PORT}/v1/sessions`);
    expect(unauth.status).toBe(401);

    proc.kill();
    await proc.exited;
    rmSync(DIR, { recursive: true, force: true });
  }, 20000);
});
