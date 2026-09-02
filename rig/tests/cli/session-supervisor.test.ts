import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

const CLI = join(import.meta.dir, "../../src/index.ts");
const XDG = join(tmpdir(), `kit-session-supervisor-${process.pid}`);

describe("session --supervisor", () => {
  test("lists sessions from the given supervisor instead of starting a local runtime", async () => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });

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
        if (path === "/v1/sessions") {
          return Response.json({
            sessions: [
              {
                id: "remote-1",
                name: "relay-demo",
                agent: "devops",
                backend: "nix",
                status: "running",
              },
            ],
          });
        }
        return new Response("not found", { status: 404 });
      },
    });

    const env = { ...process.env };
    delete env.RIG_RUNTIME_URL;
    delete env.KIT_RUNTIME_URL;
    delete env.RIG_CONFIG_DIR;
    delete env.KIT_CONFIG_DIR;
    env.XDG_CONFIG_HOME = XDG;
    env.RIG_RUNTIME_TOKEN = "test-token";

    const proc = Bun.spawn(
      [
        "bun",
        "run",
        CLI,
        "session",
        "list",
        "--supervisor",
        `http://127.0.0.1:${mock.port}`,
      ],
      {
        stdout: "pipe",
        stderr: "pipe",
        env,
      },
    );

    const [exitCode, stdout, stderr] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
      new Response(proc.stderr).text(),
    ]);
    mock.stop(true);

    expect(exitCode).toBe(0);
    expect(stdout).toContain("remote-1");
    expect(stdout).toContain("relay-demo");
    expect(stderr).not.toContain("starting runtime");
  });

  test("accepts --supervisor=URL", async () => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });

    const mock = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      fetch(req) {
        const path = new URL(req.url).pathname;
        if (path === "/v1/sessions") {
          return Response.json({
            sessions: [
              {
                id: "eq-1",
                name: "equals-flag",
                agent: "devops",
                backend: "nix",
                status: "running",
              },
            ],
          });
        }
        return new Response("not found", { status: 404 });
      },
    });

    const env = { ...process.env };
    delete env.RIG_RUNTIME_URL;
    delete env.KIT_RUNTIME_URL;
    env.XDG_CONFIG_HOME = XDG;
    env.RIG_RUNTIME_TOKEN = "test-token";

    const proc = Bun.spawn(
      [
        "bun",
        "run",
        CLI,
        "session",
        "list",
        `--supervisor=http://127.0.0.1:${mock.port}`,
      ],
      { stdout: "pipe", stderr: "pipe", env },
    );
    const [exitCode, stdout] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
    ]);
    mock.stop(true);

    expect(exitCode).toBe(0);
    expect(stdout).toContain("equals-flag");
  });

  test("session create posts a remote image ref without resolving the local catalog", async () => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });

    let posted: { agent?: string; image?: string } | undefined;
    const mock = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      async fetch(req) {
        const path = new URL(req.url).pathname;
        if (path === "/healthz") {
          return Response.json({
            ok: true,
            service: "rig-runtime",
            version: "0.0.0-mock",
          });
        }
        if (path === "/v1/sessions" && req.method === "POST") {
          posted = (await req.json()) as { agent?: string; image?: string };
          return Response.json(
            {
              id: "img-1",
              name: "deepwriter",
              agent: posted.agent,
              backend: "nix",
              status: "running",
            },
            { status: 201 },
          );
        }
        return new Response("not found", { status: 404 });
      },
    });

    const env = { ...process.env };
    delete env.RIG_RUNTIME_URL;
    delete env.KIT_RUNTIME_URL;
    delete env.RIG_CONFIG_DIR;
    delete env.KIT_CONFIG_DIR;
    env.XDG_CONFIG_HOME = XDG;
    env.RIG_RUNTIME_TOKEN = "test-token";

    const image = "repo.slopkit.dev/agents/deepwriter:latest";
    const proc = Bun.spawn(
      [
        "bun",
        "run",
        CLI,
        "session",
        "create",
        "--agent",
        image,
        "--supervisor",
        `http://127.0.0.1:${mock.port}`,
      ],
      { stdout: "pipe", stderr: "pipe", env },
    );

    const [exitCode, stdout, stderr] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
      new Response(proc.stderr).text(),
    ]);
    mock.stop(true);

    expect(stderr).not.toContain("unknown agent");
    expect(exitCode).toBe(0);
    expect(posted?.agent).toBe(image);
    expect(posted?.image).toBe(image);
    expect(stdout).toContain("img-1");
  });

  test("session create paints the pull TUI from remote transfer progress", async () => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });

    let polls = 0;
    const transfer = {
      action: "pull" as const,
      title: "deepwriter",
      units: [
        { name: "git", status: "done" as const, sizeBytes: 10 * 1024 * 1024 },
        { name: "shell", status: "building" as const },
      ],
    };
    const mock = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      fetch(req) {
        const path = new URL(req.url).pathname;
        if (path === "/healthz") {
          return Response.json({ ok: true, service: "rig-runtime", version: "0.0.0-mock" });
        }
        if (path === "/v1/sessions" && req.method === "POST") {
          return Response.json(
            {
              id: "tui-1",
              name: "deepwriter",
              agent: "deepwriter",
              backend: "nix",
              status: "creating",
              transfer,
              progress: "pull deepwriter  1 pushed · 1 building · 2 total  ·  10 MiB",
            },
            { status: 201 },
          );
        }
        if (path === "/v1/sessions/tui-1") {
          polls++;
          if (polls < 2) {
            return Response.json({
              id: "tui-1",
              name: "deepwriter",
              agent: "deepwriter",
              backend: "nix",
              status: "creating",
              transfer,
              progress: "pull deepwriter  1 pushed · 1 building · 2 total  ·  10 MiB",
            });
          }
          return Response.json({
            id: "tui-1",
            name: "deepwriter",
            agent: "deepwriter",
            backend: "nix",
            status: "running",
          });
        }
        return new Response("not found", { status: 404 });
      },
    });

    const env = { ...process.env };
    delete env.RIG_RUNTIME_URL;
    delete env.KIT_RUNTIME_URL;
    env.XDG_CONFIG_HOME = XDG;
    env.RIG_RUNTIME_TOKEN = "test-token";
    env.RIG_NO_TUI = "1";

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
      { stdout: "pipe", stderr: "pipe", env },
    );
    const [exitCode, stdout, stderr] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
      new Response(proc.stderr).text(),
    ]);
    mock.stop(true);

    expect(exitCode).toBe(0);
    expect(stderr).toContain("1 pushed · 1 building · 2 total");
    expect(stderr).toContain("10 MiB");
    expect(stdout).toContain("tui-1");
  });
});
