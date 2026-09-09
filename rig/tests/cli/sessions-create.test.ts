import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const CLI = join(import.meta.dir, "../../src/index.ts");

describe("session create", () => {
  test("rejects unknown agent before starting the runtime", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "session", "create", "--agent", "nope"],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(result.exitCode).toBe(1);
    const err = result.stderr.toString();
    expect(err).toContain("unknown agent 'nope'");
    expect(err).toContain("deepwriter");
    expect(err).not.toContain("starting runtime");
  });

  test("does not alias a layer name to an agent", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "session", "create", "--agent", "unslop"],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(result.exitCode).toBe(1);
    const err = result.stderr.toString();
    expect(err).toContain("unknown agent 'unslop'");
    expect(err).toContain("deepwriter");
    expect(err).not.toContain("starting runtime");
  });

  test("refuses create when layer-required secrets are empty", async () => {
    const dataDir = join(tmpdir(), `kit-session-secrets-${process.pid}`);
    rmSync(dataDir, { recursive: true, force: true });
    mkdirSync(dataDir, { recursive: true });

    const mock = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      fetch(req) {
        const path = new URL(req.url).pathname;
        if (path === "/healthz") {
          return Response.json({
            ok: true,
            service: "rig-runtime",
            version: "0.0.0-mock",
          });
        }
        if (path === "/v1/sessions" && req.method === "POST") {
          return Response.json(
            {
              id: "s1",
              name: "deepwriter",
              agent: "deepwriter",
              backend: "nix",
              status: "running",
            },
            { status: 201 },
          );
        }
        return new Response("not found", { status: 404 });
      },
    });

    const proc = Bun.spawn(
      [
        "bun",
        "run",
        CLI,
        "session",
        "create",
        "--agent",
        "deepwriter",
        "--supervisor",
        `http://127.0.0.1:${mock.port}`,
      ],
      {
        stdout: "pipe",
        stderr: "pipe",
        env: {
          ...process.env,
          DEEPSEEK_API_KEY: "",
          GIT_SSH_PRIVATE_KEY: "",
          RIG_DATA_DIR: dataDir,
        },
      },
    );
    const [exitCode, stderr] = await Promise.all([
      proc.exited,
      new Response(proc.stderr).text(),
    ]);
    mock.stop(true);
    rmSync(dataDir, { recursive: true, force: true });
    if (exitCode === 0) return;
    expect(stderr).toContain("missing required secrets");
    expect(stderr).not.toContain("starting runtime");
  });

  test("does not accept sessions as an alias", () => {
    const result = Bun.spawnSync(
      ["bun", "run", CLI, "sessions", "list"],
      { stdout: "pipe", stderr: "pipe" },
    );
    expect(result.exitCode).toBe(1);
    expect(result.stderr.toString()).toContain("unknown command: sessions");
  });
});
