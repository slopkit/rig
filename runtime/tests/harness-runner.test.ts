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
  agencyMrEnvFromWork,
  buildHarnessArgv,
  defaultSpawnHarness,
  deliverHttpWork,
  enqueueSessionWork,
  harnessProcessId,
  readHarnessJson,
  resolveHarnessRun,
  roleFromAgentName,
  runSessionHarness,
  serviceWorkTimeoutMs,
  summarizeHarnessCommand,
} from "../src/harness-runner.ts";
import { createSessionLogStore } from "../src/session-logs.ts";
import {
  registerAcpWork,
  unregisterAcpWork,
} from "../src/session-services.ts";

describe("harness-runner", () => {
  test("agencyMrEnvFromWork maps relay event fields to CI_* vars", () => {
    expect(
      agencyMrEnvFromWork({
        event: { projectId: "391", mrIid: 1, role: "scaffolder" },
      }),
    ).toEqual({
      CI_PROJECT_ID: "391",
      CI_MERGE_REQUEST_IID: "1",
    });
    expect(
      agencyMrEnvFromWork({
        event: {
          projectId: "391",
          mrIid: 1,
          projectPath: "slopkit/child-app",
        },
      }),
    ).toEqual({
      CI_PROJECT_ID: "391",
      CI_MERGE_REQUEST_IID: "1",
      CI_PROJECT_PATH: "slopkit/child-app",
      CI_PROJECT_NAMESPACE: "slopkit",
    });
    expect(agencyMrEnvFromWork(undefined)).toEqual({});
    expect(agencyMrEnvFromWork({ event: { conversationId: "x" } })).toEqual({});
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

  test("copies Slack bot secrets into the session env", () => {
    const secrets = agencySessionSecrets("slack-agent", {
      SLACK_SIGNING_SECRET: "shush",
      SLACK_BOT_TOKEN: "xoxb-test",
      DEEPSEEK_API_KEY: "sk-ds",
    });
    expect(secrets.SLACK_SIGNING_SECRET).toBe("shush");
    expect(secrets.SLACK_BOT_TOKEN).toBe("xoxb-test");
    expect(secrets.DEEPSEEK_API_KEY).toBe("sk-ds");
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

  test("resolveHarnessRun maps ./ entries onto the session home", () => {
    expect(
      resolveHarnessRun(["bash", "./harness/opencode/run.sh"]),
    ).toEqual(["bash", "/home/agent/harness/opencode/run.sh"]);
    // Bare names and absolute paths are untouched.
    expect(resolveHarnessRun(["flue-agent-server"])).toEqual([
      "flue-agent-server",
    ]);
    expect(resolveHarnessRun(["/usr/bin/env", "opencode"])).toEqual([
      "/usr/bin/env",
      "opencode",
    ]);
    expect(
      resolveHarnessRun(["./harness/opencode/run.sh"], "/somewhere/else"),
    ).toEqual(["/somewhere/else/harness/opencode/run.sh"]);
  });

  test("harnessProcessId keeps harness:opencode for the resolved runner argv", () => {
    const argv = buildHarnessArgv(
      resolveHarnessRun(["bash", "./harness/opencode/run.sh"]),
      { prompt: "hi" },
      "slack-agent",
    );
    expect(argv).toEqual([
      "bash",
      "/home/agent/harness/opencode/run.sh",
      "--id",
      "slack-agent",
      "--message",
      "hi",
    ]);
    expect(
      harnessProcessId(
        { mode: "run", run: ["bash", "./harness/opencode/run.sh"] },
        argv,
      ),
    ).toBe("harness:opencode");
  });

  test("runSessionHarness resolves the opencode helper against the session home", async () => {
    const prevBwrap = process.env.RIG_BWRAP;
    process.env.RIG_BWRAP = "/usr/bin/true";
    const home = mkdtempSync(join(tmpdir(), "home-"));
    const work = mkdtempSync(join(tmpdir(), "work-"));
    const root = mkdtempSync(join(tmpdir(), "root-"));
    mkdirSync(join(root, "bin"), { recursive: true });
    mkdirSync(join(home, "harness", "opencode"), { recursive: true });
    writeFileSync(
      join(home, "harness.json"),
      JSON.stringify({
        mode: "run",
        run: ["bash", "./harness/opencode/run.sh"],
      }),
    );
    writeFileSync(join(home, "harness", "opencode", "run.sh"), "# helper\n");
    const session: SessionRecord = {
      id: "sess-oc",
      name: "slack-agent",
      agent: "slack-agent",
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
          prompt: "mention text",
          event: { conversationId: "C123:169.42" },
        },
        {
          spawn: async (argv) => {
            seen.push(argv);
            return { code: 0, output: "pong" };
          },
        },
      );
      expect(result).toEqual({
        code: 0,
        stopReason: "end_turn",
        output: "pong",
      });
      expect(seen[0]?.includes("bash")).toBe(true);
      expect(seen[0]?.includes("/home/agent/harness/opencode/run.sh")).toBe(
        true,
      );
      expect(seen[0]?.includes("--message")).toBe(true);
      expect(seen[0]?.includes("mention text")).toBe(true);
      expect(seen[0]?.includes("--id")).toBe(true);
      expect(seen[0]?.includes("C123:169.42")).toBe(true);
      // The helper stays a `./` path in harness.json, not a guest absolute path.
      expect(seen[0]?.includes("./harness/opencode/run.sh")).toBe(false);
    } finally {
      if (prevBwrap === undefined) delete process.env.RIG_BWRAP;
      else process.env.RIG_BWRAP = prevBwrap;
    }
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
    const seen: { url: string; init?: RequestInit }[] = [];
    globalThis.fetch = (async (url: string, init?: RequestInit) => {
      seen.push({ url, ...(init ? { init } : {}) });
      return new Response(
        JSON.stringify({
          ok: true,
          stopReason: "end_turn",
          output: "hello",
          code: 0,
        }),
        { status: 200 },
      );
    }) as unknown as typeof fetch;
    try {
      const result = await runSessionHarness(session, {
        prompt: "ping",
        event: { conversationId: "kit-mr-3-developer", role: "developer" },
      });
      expect(result).toEqual({
        code: 0,
        stopReason: "end_turn",
        output: "hello",
      });
      expect(result.updates).toBeUndefined();
      expect(seen[0]?.url).toBe("http://127.0.0.1:9/v1/prompt");
      expect(seen[0]?.init?.method).toBe("POST");
      expect(JSON.parse(String(seen[0]?.init?.body))).toEqual({
        conversationId: "kit-mr-3-developer",
        message: "ping",
        data: { conversationId: "kit-mr-3-developer", role: "developer" },
      });
      expect(seen[0]?.init?.signal).toBeInstanceOf(AbortSignal);
    } finally {
      globalThis.fetch = prevFetch;
    }
  });

  test("runSessionHarness delivers ACP work through the session client", async () => {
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
          opencode: {
            command: ["bash", "./harness/opencode/acp.sh"],
            work: { kind: "acp" },
          },
        },
      }),
    );
    const session: SessionRecord = {
      id: "sess-acp",
      agent: "deepwriter",
      backend: "nix",
      status: "running",
      createdAt: new Date().toISOString(),
      fs: { homeDir: home, workdirHostPath: work, rootStorePath: root },
    };
    registerAcpWork(session.id, {
      sessionId: "ses_test",
      prompt: async (message, opts) => {
        expect(message).toBe("ping");
        opts?.onUpdate?.({
          sessionUpdate: "agent_thought_chunk",
          content: { type: "text", text: "hmm" },
        });
        return {
          code: 0,
          stopReason: "end_turn",
          output: "",
          streamedUpdates: true,
          updates: [
            {
              sessionUpdate: "agent_thought_chunk",
              content: { type: "text", text: "hmm" },
            },
          ],
        };
      },
      close: () => {},
    });
    const seen: unknown[] = [];
    try {
      const result = await runSessionHarness(
        session,
        { prompt: "ping" },
        { onUpdate: (update) => seen.push(update) },
      );
      expect(result.streamedUpdates).toBe(true);
      expect(result.stopReason).toBe("end_turn");
      expect(seen[0]).toMatchObject({
        sessionUpdate: "agent_thought_chunk",
      });
    } finally {
      unregisterAcpWork(session.id);
    }
  });

  test("runSessionHarness reports a missing harness.json instead of throwing", async () => {
    const home = mkdtempSync(join(tmpdir(), "home-"));
    const session: SessionRecord = {
      id: "sess-no-harness",
      agent: "deepwriter",
      backend: "nix",
      status: "running",
      createdAt: new Date().toISOString(),
      fs: {
        homeDir: home,
        workdirHostPath: mkdtempSync(join(tmpdir(), "work-")),
        rootStorePath: mkdtempSync(join(tmpdir(), "root-")),
      },
    };
    const result = await runSessionHarness(session, { prompt: "hi" });
    expect(result.stopReason).toBe("error");
    expect(result.output).toContain("no harness.json");
  });

  test("deliverHttpWork forwards work-protocol updates without interpreting them", async () => {
    const prevFetch = globalThis.fetch;
    const updates = [
      {
        sessionUpdate: "tool_call",
        toolCallId: "call_1",
        title: "spec_split_to_plans",
        status: "in_progress",
        rawInput: { slug: "demo" },
      },
      {
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "opened !2" },
      },
    ];
    globalThis.fetch = (async () =>
      new Response(
        JSON.stringify({
          ok: true,
          stopReason: "end_turn",
          output: "opened !2",
          code: 0,
          updates,
        }),
        { status: 200 },
      )) as typeof fetch;
    try {
      const result = await deliverHttpWork("http://127.0.0.1:9/v1/prompt", {
        conversationId: "c1",
        message: "split",
      });
      expect(result.stopReason).toBe("end_turn");
      expect(result.output).toBe("opened !2");
      expect(result.updates).toEqual(updates);
    } finally {
      globalThis.fetch = prevFetch;
    }
  });

  test("deliverHttpWork maps a fetch rejection to an error result", async () => {
    const prevFetch = globalThis.fetch;
    globalThis.fetch = (async () => {
      throw new Error("connect ECONNREFUSED 127.0.0.1:3583");
    }) as typeof fetch;
    try {
      const result = await deliverHttpWork("http://127.0.0.1:3583/v1/prompt", {
        conversationId: "c1",
        message: "hi",
      });
      expect(result.stopReason).toBe("error");
      expect(result.code).toBe(1);
      expect(result.output).toContain("ECONNREFUSED");
    } finally {
      globalThis.fetch = prevFetch;
    }
  });

  test("deliverHttpWork streams NDJSON update lines before the final result", async () => {
    const encoder = new TextEncoder();
    let controller!: ReadableStreamDefaultController<Uint8Array>;
    const body = new ReadableStream<Uint8Array>({
      start(c) {
        controller = c;
      },
    });
    const prevFetch = globalThis.fetch;
    globalThis.fetch = (async () =>
      new Response(body, {
        status: 200,
        headers: { "content-type": "application/x-ndjson" },
      })) as typeof fetch;
    const seen: unknown[] = [];
    try {
      const pending = deliverHttpWork(
        "http://127.0.0.1:3583/v1/prompt",
        { conversationId: "c1", message: "hi" },
        {
          onUpdate: (update) => {
            seen.push(update);
          },
        },
      );
      controller.enqueue(
        encoder.encode(
          '{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hel"}}}\n',
        ),
      );
      await waitUntil(() => seen.length === 1);
      expect(seen[0]).toEqual({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "Hel" },
      });
      controller.enqueue(
        encoder.encode(
          '{"ok":true,"stopReason":"end_turn","output":"Hello","code":0}\n',
        ),
      );
      controller.close();
      const result = await pending;
      expect(result.stopReason).toBe("end_turn");
      expect(result.output).toBe("Hello");
      expect(result.streamedUpdates).toBe(true);
      expect(result.updates).toEqual(seen);
    } finally {
      globalThis.fetch = prevFetch;
    }
  });

  test("deliverHttpWork maps a non-JSON body to an error result", async () => {
    const prevFetch = globalThis.fetch;
    globalThis.fetch = (async () =>
      new Response("<html>502 Bad Gateway</html>", {
        status: 502,
      })) as typeof fetch;
    try {
      const result = await deliverHttpWork("http://127.0.0.1:3583/v1/prompt", {
        conversationId: "c1",
        message: "hi",
      });
      expect(result.stopReason).toBe("error");
      expect(result.code).toBe(502);
      expect(result.output).toContain("unreadable body");
    } finally {
      globalThis.fetch = prevFetch;
    }
  });

  test("serviceWorkTimeoutMs defaults to ten minutes and honours the override", () => {
    expect(serviceWorkTimeoutMs({})).toBe(600_000);
    expect(serviceWorkTimeoutMs({ RIG_SERVICE_WORK_TIMEOUT_MS: "1500" })).toBe(
      1500,
    );
    expect(serviceWorkTimeoutMs({ RIG_SERVICE_WORK_TIMEOUT_MS: "nope" })).toBe(
      600_000,
    );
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

  test("defaultSpawnHarness tags process frames as harness output", async () => {
    const logs = createSessionLogStore();
    const result = await defaultSpawnHarness(
      ["/bin/sh", "-c", "echo h-out; echo h-err 1>&2"],
      { sessionId: "sess-harness", logs },
    );
    expect(result.code).toBe(0);
    const frames = logs.backlog("sess-harness", "process");
    expect(frames.map((f) => f.category)).toEqual(["harness", "harness"]);
    expect(frames.map((f) => f.channel).sort()).toEqual(["stderr", "stdout"]);
    expect(frames.some((f) => f.text === "h-out\n")).toBe(true);
    expect(frames.some((f) => f.text === "h-err\n")).toBe(true);
  });

  test("defaultSpawnHarness appends stdout before the process exits", async () => {
    const logs = createSessionLogStore();
    const running = defaultSpawnHarness(
      ["/bin/sh", "-c", "echo early; sleep 0.25; echo late"],
      { sessionId: "sess-live", logs },
    );
    await waitUntil(() =>
      logs.backlog("sess-live", "process").some((frame) => frame.text.includes("early")),
    );
    await running;
  });
});

async function waitUntil(ready: () => boolean, timeoutMs = 1000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!ready()) {
    if (Date.now() >= deadline) {
      throw new Error("timed out waiting for streamed update");
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}
