import { describe, expect, test, afterAll, beforeEach } from "bun:test";
import { existsSync, rmSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { runtimeFromEnv } from "../../src/lib/runtime-client.ts";

describe("rig runtime restart", () => {
  const CERT_DIR = join(tmpdir(), `kit-restart-certs-${process.pid}`);
  const ROOT = join(import.meta.dir, "../../..");
  const XDG = join(tmpdir(), `kit-restart-xdg-${process.pid}`);
  const port = 19743 + (process.pid % 200);
  const prevXdg = process.env.XDG_CONFIG_HOME;

  beforeEach(() => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });
    process.env.XDG_CONFIG_HOME = XDG;
    delete process.env.KIT_CONFIG_DIR;
    delete process.env.RIG_CONFIG_DIR;
    delete process.env.KIT_RUNTIME_CONNECT;
    delete process.env.RIG_RUNTIME_CONNECT;
    delete process.env.KIT_RUNTIME_URL;
    delete process.env.RIG_RUNTIME_URL;
    delete process.env.KIT_RUNTIME_TOKEN;
    delete process.env.RIG_RUNTIME_TOKEN;
    delete process.env.KIT_RUNTIME_PORT;
    delete process.env.RIG_RUNTIME_PORT;
  });

  afterAll(() => {
    try {
      const pidFile = join(XDG, "rig", "runtime.pid");
      if (existsSync(pidFile)) {
        const pid = Number(readFileSync(pidFile, "utf8").trim());
        if (pid > 0) process.kill(pid);
      }
    } catch {
      /* ignore */
    }
    rmSync(CERT_DIR, { recursive: true, force: true });
    rmSync(XDG, { recursive: true, force: true });
    if (prevXdg === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = prevXdg;
  });

  test("restart stops then starts a capable runtime", async () => {
    const { ensureRuntimeBackground, restartRuntimeBackground } = await import(
      "../../src/lib/serve.ts"
    );
    process.env.KIT_RUNTIME_PORT = String(port);
    await ensureRuntimeBackground({ root: ROOT, port, certDir: CERT_DIR });
    const firstPid = Number(
      readFileSync(join(XDG, "rig", "runtime.pid"), "utf8").trim(),
    );
    expect(firstPid).toBeGreaterThan(0);

    const r = await restartRuntimeBackground({
      root: ROOT,
      port,
      certDir: CERT_DIR,
    });
    expect(r.url).toBe(`https://127.0.0.1:${port}`);
    const secondPid = Number(
      readFileSync(join(XDG, "rig", "runtime.pid"), "utf8").trim(),
    );
    expect(secondPid).toBeGreaterThan(0);
    expect(secondPid).not.toBe(firstPid);

    const client = runtimeFromEnv();
    const health = await fetch(`${client.baseUrl}/healthz`, {
      // @ts-expect-error Bun tls
      tls: { rejectUnauthorized: false },
    });
    expect(health.ok).toBe(true);
    const { RUNTIME_VERSION } = await import("../../../runtime/src/version.ts");
    const body = (await health.json()) as { version?: string };
    expect(body.version).toBe(RUNTIME_VERSION);
  }, 30000);
  test("runtime start defaults to background and exits", async () => {
    process.env.KIT_RUNTIME_PORT = String(port + 1);
    const proc = Bun.spawn(
      ["bun", "run", "./rig/src/index.ts", "runtime", "start", "--port", String(port + 1)],
      {
        cwd: ROOT,
        env: {
          ...process.env,
          XDG_CONFIG_HOME: XDG,
          KIT_RUNTIME_PORT: String(port + 1),
        },
        stdout: "pipe",
        stderr: "pipe",
      },
    );
    const [code, out, err] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
      new Response(proc.stderr).text(),
    ]);
    expect(code).toBe(0);
    const combined = `${out}\n${err}`;
    expect(combined).toMatch(/runtime (started \(background\)|already up)/);
    expect(existsSync(join(XDG, "rig", "runtime.pid"))).toBe(true);
  }, 30000);
});

describe("rig runtime CLI usage", () => {
  test("help lists runtime restart", async () => {
    const proc = Bun.spawn(
      ["bun", "run", "./rig/src/index.ts", "help"],
      { cwd: join(import.meta.dir, "../../.."), stdout: "pipe", stderr: "pipe" },
    );
    const out = await new Response(proc.stdout).text();
    await proc.exited;
    expect(out).toContain("rig runtime start");
    expect(out).toContain("--foreground");
    expect(out).toContain("rig runtime restart");
    expect(out).toContain("rig runtime stop");
    expect(out).toContain("rig runtime status");
    expect(out).not.toContain("kit serve");
  });
});
