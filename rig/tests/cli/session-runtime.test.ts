import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import type { ArtifactCard } from "../../src/lib/card.ts";
import { openRigDb, recordPulledImage } from "../../src/lib/local-images.ts";

const CLI = join(import.meta.dir, "../../src/index.ts");
const XDG = join(tmpdir(), `kit-session-runtime-${process.pid}`);

describe("session --runtime", () => {
  test("lists sessions from the given runtime instead of starting a local runtime", async () => {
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
        "--runtime",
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

  test("accepts --runtime=URL", async () => {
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
        `--runtime=http://127.0.0.1:${mock.port}`,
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
        "--runtime",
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
    expect(stdout).toContain("/sessions/deepwriter");
    expect(stdout).not.toContain('"status"');
  });

  test("session create prints a one-time login link", async () => {
    rmSync(XDG, { recursive: true, force: true });
    mkdirSync(XDG, { recursive: true });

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
          return Response.json(
            {
              id: "login-1",
              name: "deepwriter",
              agent: "deepwriter",
              backend: "nix",
              status: "running",
            },
            { status: 201 },
          );
        }
        if (path === "/v1/login-tickets" && req.method === "POST") {
          const auth = req.headers.get("authorization");
          if (auth !== "Bearer test-token") {
            return new Response("unauthorized", { status: 401 });
          }
          return Response.json({ token: "ticket-one" }, { status: 201 });
        }
        return new Response("not found", { status: 404 });
      },
    });
    const port = mock.port;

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
        "create",
        "--agent",
        "deepwriter",
        "--runtime",
        `http://127.0.0.1:${port}`,
      ],
      { stdout: "pipe", stderr: "pipe", env },
    );
    const [exitCode, stdout] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
    ]);
    mock.stop(true);

    expect(exitCode).toBe(0);
    expect(stdout).toContain(
      `http://127.0.0.1:${port}/sessions/deepwriter?login=ticket-one`,
    );
    expect(stdout).not.toContain("test-token");
  });

  test("session create resolves a pulled agent name without a local flake", async () => {
    const dataDir = join(tmpdir(), `kit-pulled-session-${process.pid}`);
    const emptyRoot = join(tmpdir(), `kit-empty-root-${process.pid}`);
    rmSync(dataDir, { recursive: true, force: true });
    rmSync(emptyRoot, { recursive: true, force: true });
    mkdirSync(dataDir, { recursive: true });
    mkdirSync(emptyRoot, { recursive: true });

    const image = "https://repo.slopkit.dev/agents/agency-developer@8381ec82";
    const card: ArtifactCard = {
      kind: "agent",
      name: "agency-developer",
      tag: "8381ec82",
      description: "agency-developer",
      repo: "https://repo.slopkit.dev",
      image,
      avatarUrl: "avatar.png",
      compose: ["base", "flue"],
      depends: [],
      layers: [],
      secrets: [],
      skills: [],
      mcp: [],
      sandbox: { networkAllow: 0, writeAllow: 0 },
      storePath: "/nix/store/13ajb8fynp957f71lmsfg9hwczby4649-kit-agent-agency-developer-root",
      cacheUrl: "https://repo.slopkit.dev/cache",
      sizeBytes: 1,
      sizeMiB: 0,
      pulls: 1,
      versions: [],
      publishedAt: new Date().toISOString(),
      pullCommand: "rig pull",
    };
    const db = openRigDb(dataDir);
    recordPulledImage(db, {
      image,
      card,
      storePath: card.storePath,
      cacheUrl: card.cacheUrl ?? "https://repo.slopkit.dev/cache",
      fetched: [],
      reused: [],
    });
    db.close();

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
              id: "pulled-1",
              name: "agency-developer",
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
    delete env.KIT_ROOT;
    delete env.AGENTFILE_ROOT;
    env.XDG_CONFIG_HOME = XDG;
    env.RIG_RUNTIME_TOKEN = "test-token";
    env.RIG_ROOT = emptyRoot;
    env.RIG_DATA_DIR = dataDir;

    const proc = Bun.spawn(
      [
        "bun",
        "run",
        CLI,
        "session",
        "create",
        "--agent",
        "agency-developer",
        "--runtime",
        `http://127.0.0.1:${mock.port}`,
      ],
      { stdout: "pipe", stderr: "pipe", env, cwd: emptyRoot },
    );

    const [exitCode, stdout, stderr] = await Promise.all([
      proc.exited,
      new Response(proc.stdout).text(),
      new Response(proc.stderr).text(),
    ]);
    mock.stop(true);
    rmSync(dataDir, { recursive: true, force: true });
    rmSync(emptyRoot, { recursive: true, force: true });

    expect(stderr).not.toContain("flake.nix");
    expect(stderr).not.toContain("rig.catalog");
    expect(exitCode).toBe(0);
    expect(posted?.agent).toBe(image);
    expect(posted?.image).toBe("agency-developer");
    expect(stdout).toContain("pulled-1");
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
        "--runtime",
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
    expect(stderr).toContain("1 pulled · 1 pulling · 2 total");
    expect(stderr).toContain("10 MiB");
    expect(stdout).toContain("tui-1");
  });
});
