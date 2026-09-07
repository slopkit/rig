import { describe, expect, test } from "bun:test";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { SessionRecord } from "../src/backends/types.ts";
import {
  agencySessionSecrets,
  buildHarnessArgv,
  enqueueSessionWork,
  readHarnessJson,
  roleFromAgentName,
  runSessionHarness,
  summarizeHarnessCommand,
} from "../src/harness-runner.ts";

describe("harness-runner", () => {
  test("summarizeHarnessCommand redacts message and data bodies", () => {
    expect(
      summarizeHarnessCommand([
        "flue",
        "run",
        "agent.ts",
        "--id",
        "kit-1",
        "--message",
        "secret prompt text",
        "--data",
        "{\"role\":\"scaffolder\"}",
      ]),
    ).toBe(
      "flue run agent.ts --id kit-1 --message <18 bytes> --data <21 bytes>",
    );
  });

  test("readHarnessJson loads run argv", () => {
    const dir = mkdtempSync(join(tmpdir(), "harness-"));
    writeFileSync(
      join(dir, "harness.json"),
      JSON.stringify({ run: ["flue", "run", "@slopkit/agency/agents/developer"] }),
    );
    expect(readHarnessJson(dir)).toEqual({
      run: ["flue", "run", "@slopkit/agency/agents/developer"],
    });
  });

  test("buildHarnessArgv adds --id --message --data", () => {
    const argv = buildHarnessArgv(["flue", "run", "dev"], {
      prompt: "hello",
      event: { conversationId: "kit-mr-1-developer", role: "developer" },
    });
    expect(argv).toEqual([
      "flue",
      "run",
      "dev",
      "--id",
      "kit-mr-1-developer",
      "--message",
      "hello",
      "--data",
      JSON.stringify({ conversationId: "kit-mr-1-developer", role: "developer" }),
    ]);
  });

  test("KIT_TOKEN_<ROLE> maps onto GITLAB_TOKEN", () => {
    expect(roleFromAgentName("agency-developer")).toBe("developer");
    expect(roleFromAgentName("repo.slopkit.dev/agency-scaffolder:latest")).toBe(
      "scaffolder",
    );
    const secrets = agencySessionSecrets("agency-developer", {
      KIT_TOKEN_DEVELOPER: "glpat-role",
      DEEPSEEK_API_KEY: "sk-ds",
      FLUE_DATABASE_URL: "postgres://x",
    });
    expect(secrets.GITLAB_TOKEN).toBe("glpat-role");
    expect(secrets.DEEPSEEK_API_KEY).toBe("sk-ds");
    expect(secrets.GITLAB_HOST).toBe("gitlab.techtailors.net");
  });

  test("image refs still map KIT_TOKEN_<ROLE> for clone and Flue", () => {
    const secrets = agencySessionSecrets(
      "repo.slopkit.dev/agency-scaffolder:latest",
      {
        GITLAB_TOKEN: "glpat-group",
        KIT_TOKEN_SCAFFOLDER: "glpat-scaf",
      },
    );
    expect(secrets.GITLAB_TOKEN).toBe("glpat-scaf");
  });

  test("enqueueSessionWork runs FIFO per session", async () => {
    const order: number[] = [];
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const a = enqueueSessionWork("s1", async () => {
      await firstGate;
      order.push(1);
    });
    const b = enqueueSessionWork("s1", async () => {
      order.push(2);
    });
    releaseFirst();
    await Promise.all([a, b]);
    expect(order).toEqual([1, 2]);
  });

  test("runSessionHarness passes session id as --id when work has no conversationId", async () => {
    const prevBwrap = process.env.RIG_BWRAP;
    process.env.RIG_BWRAP = "/usr/bin/true";
    const home = mkdtempSync(join(tmpdir(), "home-"));
    const work = mkdtempSync(join(tmpdir(), "work-"));
    const root = mkdtempSync(join(tmpdir(), "root-"));
    mkdirSync(join(root, "bin"), { recursive: true });
    writeFileSync(
      join(home, "harness.json"),
      JSON.stringify({ run: ["flue", "run", "dev"] }),
    );
    const session: SessionRecord = {
      id: "sess-1",
      name: "interactive",
      agent: "deepwriter",
      backend: "nix",
      status: "running",
      createdAt: new Date().toISOString(),
      fs: { homeDir: home, workdirHostPath: work, rootStorePath: root },
    };
    const seen: string[][] = [];
    try {
      await runSessionHarness(session, { prompt: "hello" }, {
        spawn: async (argv) => {
          seen.push(argv);
          return { code: 0, output: "ok" };
        },
      });
      expect(seen[0]?.includes("--id")).toBe(true);
      expect(seen[0]?.includes("sess-1")).toBe(true);
    } finally {
      if (prevBwrap === undefined) delete process.env.RIG_BWRAP;
      else process.env.RIG_BWRAP = prevBwrap;
    }
  });

  test("runSessionHarness spawns recorded argv and does not return the stub string", async () => {
    const prevBwrap = process.env.RIG_BWRAP;
    process.env.RIG_BWRAP = "/usr/bin/true";
    const home = mkdtempSync(join(tmpdir(), "home-"));
    const work = mkdtempSync(join(tmpdir(), "work-"));
    const root = mkdtempSync(join(tmpdir(), "root-"));
    mkdirSync(join(root, "bin"), { recursive: true });
    writeFileSync(
      join(home, "harness.json"),
      JSON.stringify({ run: ["flue", "run", "@slopkit/agency/agents/developer"] }),
    );
    const session: SessionRecord = {
      id: "sess-1",
      name: "agency-1-2-developer",
      agent: "agency-developer",
      backend: "nix",
      status: "running",
      createdAt: new Date().toISOString(),
      fs: { homeDir: home, workdirHostPath: work, rootStorePath: root },
    };
    const seen: string[][] = [];
    try {
      const result = await runSessionHarness(
        session,
        {
          prompt: "implement the plan",
          event: { conversationId: "kit-mr-9-developer", role: "developer" },
        },
        {
          env: { KIT_TOKEN_DEVELOPER: "glpat-x", DEEPSEEK_API_KEY: "k" },
          spawn: async (argv) => {
            seen.push(argv);
            return { code: 0, output: "flue ok" };
          },
        },
      );
      expect(result.stopReason).toBe("end_turn");
      expect(result.output).not.toContain("harness bridge stub");
      expect(seen[0]?.some((a) => a.includes("flue"))).toBe(true);
      expect(seen[0]?.includes("--message")).toBe(true);
      expect(seen[0]?.includes("implement the plan")).toBe(true);
      expect(seen[0]?.includes("glpat-x")).toBe(true);
    } finally {
      if (prevBwrap === undefined) delete process.env.RIG_BWRAP;
      else process.env.RIG_BWRAP = prevBwrap;
    }
  });

  test("runSessionHarness posts to services.json work URL when mode is service", async () => {
    const home = mkdtempSync(join(tmpdir(), "home-"));
    const work = mkdtempSync(join(tmpdir(), "work-"));
    const root = mkdtempSync(join(tmpdir(), "root-"));
    writeFileSync(
      join(home, "harness.json"),
      JSON.stringify({ mode: "service" }),
    );
    writeFileSync(
      join(home, "services.json"),
      JSON.stringify({
        services: {
          flue: {
            command: ["flue-agent-server"],
            work: { kind: "http", url: "http://127.0.0.1:9/v1/prompt" },
          },
        },
      }),
    );
    const session: SessionRecord = {
      id: "sess-service",
      name: "service-session",
      agent: "deepwriter",
      backend: "nix",
      status: "running",
      createdAt: new Date().toISOString(),
      fs: { homeDir: home, workdirHostPath: work, rootStorePath: root },
    };
    const prevFetch = globalThis.fetch;
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          ok: true,
          stopReason: "end_turn",
          output: "hello",
          code: 0,
        }),
        { status: 200 },
      )) as typeof fetch;
    try {
      const result = await runSessionHarness(session, { prompt: "ping" });
      expect(result).toEqual({
        code: 0,
        stopReason: "end_turn",
        output: "hello",
      });
    } finally {
      globalThis.fetch = prevFetch;
    }
  });

  test("runSessionHarness does not set agency NODE_PATH or create home node_modules", async () => {
    const prevBwrap = process.env.RIG_BWRAP;
    process.env.RIG_BWRAP = "/usr/bin/true";
    const home = mkdtempSync(join(tmpdir(), "home-"));
    const work = mkdtempSync(join(tmpdir(), "work-"));
    const root = mkdtempSync(join(tmpdir(), "root-"));
    mkdirSync(join(root, "bin"), { recursive: true });
    writeFileSync(
      join(home, "harness.json"),
      JSON.stringify({ run: ["echo", "ok"] }),
    );
    const session: SessionRecord = {
      id: "s1",
      name: "agency-1-1-scaffolder",
      agent: "repo.slopkit.dev/agency-scaffolder:latest",
      backend: "nix",
      status: "running",
      createdAt: new Date().toISOString(),
      fs: { homeDir: home, workdirHostPath: work, rootStorePath: root },
    };
    let seenEnv: string[] | undefined;
    try {
      await runSessionHarness(session, { prompt: "hi" }, {
        spawn: async (argv) => {
          const i = argv.indexOf("NODE_PATH");
          if (i >= 0) seenEnv = argv.slice(i, i + 2);
          return { code: 0, output: "ok" };
        },
      });
      expect(seenEnv).toBeUndefined();
      expect(existsSync(join(home, "node_modules"))).toBe(false);
    } finally {
      if (prevBwrap === undefined) delete process.env.RIG_BWRAP;
      else process.env.RIG_BWRAP = prevBwrap;
    }
  });
});
