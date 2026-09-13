import { describe, expect, spyOn, test } from "bun:test";
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  allocateEphemeralPort,
  getAcpWork,
  primaryWorkService,
  readServicesJson,
  registerAcpWork,
  rebindService,
  serviceAddress,
  startSessionServices,
  stopSessionServices,
  unregisterAcpWork,
  waitTcpReady,
  writeAgentStdin,
} from "../src/session-services.ts";
import { createSessionLogStore } from "../src/session-logs.ts";
import type { SessionRecord } from "../src/backends/types.ts";
import { fakeAcpPeer } from "./fake-acp-peer.ts";

function makeSession(root: string, id = "sess-1"): SessionRecord {
  const homeDir = join(root, "home");
  mkdirSync(homeDir, { recursive: true });
  return {
    id,
    agent: "test",
    backend: "nix",
    status: "running",
    createdAt: new Date().toISOString(),
    fs: {
      homeDir,
      workdirHostPath: join(root, "work"),
      rootStorePath: join(root, "root"),
    },
  };
}

/** Value bwrap would set for `key` (last `--setenv key value` wins). */
function setenvValue(argv: string[], key: string): string | undefined {
  let found: string | undefined;
  for (let i = 0; i + 2 < argv.length; i++) {
    if (argv[i] === "--setenv" && argv[i + 1] === key) found = argv[i + 2];
  }
  return found;
}

/** services.json as the flue harness emits it, with the template port. */
function flueServicesJson(): string {
  return JSON.stringify({
    services: {
      flue: {
        command: ["flue-agent-server"],
        env: {
          FLUE_LISTEN: "127.0.0.1:3583",
          FLUE_AGENT_MODULE: "/lib/node_modules/@slopkit/agency/src/agents/developer.ts",
          CI_PROJECT_DIR: "/home/agent/workdir",
        },
        ready: { tcp: "127.0.0.1:3583", timeoutMs: 2000 },
        work: { kind: "http", url: "http://127.0.0.1:3583/v1/prompt" },
      },
    },
  });
}

describe("session-services", () => {
  test("readServicesJson returns null when missing", () => {
    const dir = mkdtempSync(join(tmpdir(), "svc-"));
    try {
      expect(readServicesJson(dir)).toBeNull();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("waitTcpReady resolves when port accepts", async () => {
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await waitTcpReady(`127.0.0.1:${server.port}`, 2000);
    } finally {
      server.stop(true);
    }
  });

  test("waitTcpReady bounds stalled connection attempts", async () => {
    const startedAt = Date.now();
    await expect(
      waitTcpReady("192.0.2.1:9", 50),
    ).rejects.toThrow("service ready timeout");
    expect(Date.now() - startedAt).toBeLessThan(500);
  });

  test("startSessionServices spawns command and waits for ready", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-sess-"));
    const session = makeSession(root);
    const previousBwrap = process.env.KIT_BWRAP;
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          flue: {
            command: ["/bin/flue-agent-server"],
            ready: { tcp: "127.0.0.1:3599", timeoutMs: 100 },
            work: { kind: "http", url: "http://127.0.0.1:3599/v1/prompt" },
          },
        },
      }),
    );
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 7,
          exited: new Promise<number>(() => {}),
          unref: () => {},
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await startSessionServices(session, {
        allocatePort: async () => server.port,
      });
      expect(spawn).toHaveBeenCalled();
      const argv = spawn.mock.calls[0]![0] as string[];
      expect(argv.at(-1)).toBe("/bin/flue-agent-server");
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("serviceAddress falls back to the work URL", () => {
    expect(
      serviceAddress({
        command: ["x"],
        work: { kind: "http", url: "http://127.0.0.1:3583/v1/prompt" },
      }),
    ).toBe("127.0.0.1:3583");
    expect(serviceAddress({ command: ["x"] })).toBeNull();
  });

  test("rebindService rewrites env, ready and work together", () => {
    const rebound = rebindService(
      {
        command: ["flue-agent-server"],
        env: { FLUE_LISTEN: "127.0.0.1:3583", CI_PROJECT_DIR: "/home/agent/workdir" },
        ready: { tcp: "127.0.0.1:3583", timeoutMs: 1000 },
        work: { kind: "http", url: "http://127.0.0.1:3583/v1/prompt" },
      },
      41234,
    );
    expect(rebound.env?.FLUE_LISTEN).toBe("127.0.0.1:41234");
    expect(rebound.env?.CI_PROJECT_DIR).toBe("/home/agent/workdir");
    expect(rebound.ready?.tcp).toBe("127.0.0.1:41234");
    expect(rebound.ready?.timeoutMs).toBe(1000);
    expect(rebound.work?.url).toBe("http://127.0.0.1:41234/v1/prompt");
  });

  test("rebindService rewrites OPENCODE_ACP_LISTEN and ready.tcp", () => {
    const rebound = rebindService(
      {
        command: ["bash", "./harness/opencode/acp.sh"],
        env: { OPENCODE_ACP_LISTEN: "127.0.0.1:4096" },
        ready: { tcp: "127.0.0.1:4096", timeoutMs: 60000 },
        work: { kind: "acp" },
      },
      54321,
    );
    expect(rebound.env?.OPENCODE_ACP_LISTEN).toBe("127.0.0.1:54321");
    expect(rebound.ready?.tcp).toBe("127.0.0.1:54321");
    expect(rebound.work).toEqual({ kind: "acp" });
  });

  test("primaryWorkService returns acp when no http work exists", () => {
    expect(
      primaryWorkService({
        services: {
          opencode: {
            command: ["opencode", "acp"],
            work: { kind: "acp" },
          },
        },
      })?.work,
    ).toEqual({ kind: "acp" });
  });

  test("allocateEphemeralPort returns a bindable loopback port", async () => {
    const port = await allocateEphemeralPort();
    expect(port).toBeGreaterThan(0);
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    server.stop(true);
  });

  test("startSessionServices passes secrets to bwrap and rebinds the port", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-secrets-"));
    const session = makeSession(root);
    const previousBwrap = process.env.KIT_BWRAP;
    writeFileSync(join(session.fs!.homeDir, "services.json"), flueServicesJson());
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 11,
          exited: new Promise<number>(() => {}),
          unref: () => {},
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    // A live listener stands in for the service, so the ready probe passes on
    // the port the runtime allocated.
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await startSessionServices(session, {
        env: {
          GITLAB_TOKEN: "glpat-secret",
          DEEPSEEK_API_KEY: "sk-secret",
          FLUE_LISTEN: "127.0.0.1:1",
        },
        allocatePort: async () => server.port,
      });
      const argv = spawn.mock.calls[0]![0] as string[];
      expect(setenvValue(argv, "GITLAB_TOKEN")).toBe("glpat-secret");
      expect(setenvValue(argv, "DEEPSEEK_API_KEY")).toBe("sk-secret");
      // service.env wins over the secret bag for the listen address.
      expect(setenvValue(argv, "FLUE_LISTEN")).toBe(`127.0.0.1:${server.port}`);
      expect(argv).toContain("--die-with-parent");

      const persisted = readServicesJson(session.fs!.homeDir);
      expect(persisted!.services.flue!.work!.url).toBe(
        `http://127.0.0.1:${server.port}/v1/prompt`,
      );
      expect(persisted!.services.flue!.ready!.tcp).toBe(
        `127.0.0.1:${server.port}`,
      );
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("service frames are tagged service on the session", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-logs-"));
    const session = makeSession(root, "sess-svc-logs");
    const previousBwrap = process.env.KIT_BWRAP;
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          flue: {
            command: ["flue-agent-server"],
            work: { kind: "http", url: "http://127.0.0.1:3583/v1/prompt" },
          },
        },
      }),
    );
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 21,
          exited: Promise.resolve(0),
          unref: () => {},
          stdout: new Response("svc-out\n").body,
          stderr: new Response("svc-err\n").body,
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const logs = createSessionLogStore();
    try {
      await startSessionServices(session, { logs });
      const deadline = Date.now() + 2000;
      let frames = logs.backlog(session.id, "process");
      while (
        !frames.some((f) => f.text.includes("svc-out")) &&
        Date.now() < deadline
      ) {
        await Bun.sleep(10);
        frames = logs.backlog(session.id, "process");
      }
      expect(frames.map((f) => f.category)).toEqual(
        frames.map(() => "service"),
      );
      expect(frames.some((f) => f.text === "svc-out\n" && f.channel === "stdout")).toBe(true);
      expect(frames.some((f) => f.text === "svc-err\n" && f.channel === "stderr")).toBe(true);
      expect(frames.some((f) => f.text.includes("service start name=flue"))).toBe(true);
    } finally {
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("ACP services handshake over stdio without logging protocol frames", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-acp-"));
    const session = makeSession(root, "sess-acp-service");
    const previousBwrap = process.env.KIT_BWRAP;
    const peer = fakeAcpPeer();
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          opencode: {
            command: ["bash", "./harness/opencode/acp.sh"],
            env: { OPENCODE_ACP_LISTEN: "127.0.0.1:4096" },
            ready: { tcp: "127.0.0.1:4096", timeoutMs: 2000 },
            work: { kind: "acp" },
          },
        },
      }),
    );
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 31,
          exited: new Promise<number>(() => {}),
          unref: () => {},
          stdin: peer.clientIo.stdin,
          stdout: peer.clientIo.stdout,
          stderr: new Response("boot\n").body,
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const logs = createSessionLogStore();
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await startSessionServices(session, {
        allocatePort: async () => server.port,
        logs,
      });
      await waitUntil(() =>
        logs.backlog(session.id, "process").some((frame) => frame.text === "boot\n")
      );
      expect(getAcpWork(session.id)?.sessionId).toBe("ses_test");
      expect(peer.methods).toEqual(["initialize", "session/new"]);
      const processText = logs
        .backlog(session.id, "process")
        .map((frame) => frame.text)
        .join("");
      expect(processText).toContain("boot\n");
      expect(processText).not.toContain("initialize");
      expect(processText).not.toContain("jsonrpc");
      expect(writeAgentStdin(session.id, new TextEncoder().encode("attach"))).toBe(
        false,
      );
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("ACP handshake failure aborts service startup", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-acp-fail-"));
    const session = makeSession(root, "sess-acp-fail");
    const previousBwrap = process.env.KIT_BWRAP;
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          opencode: {
            command: ["opencode", "acp"],
            ready: { tcp: "127.0.0.1:4096", timeoutMs: 2000 },
            work: { kind: "acp" },
          },
        },
      }),
    );
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 32,
          exited: new Promise<number>(() => {}),
          unref: () => {},
          stdin: { write() {}, end() {} },
          stdout: new ReadableStream<Uint8Array>({
            start(controller) {
              controller.close();
            },
          }),
          stderr: new Response("boot\n").body,
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await expect(
        startSessionServices(session, {
          allocatePort: async () => server.port,
        }),
      ).rejects.toThrow("ACP peer closed stdout");
      expect(getAcpWork(session.id)).toBeUndefined();
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("a non-work sibling exit keeps the ACP work client registered", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-acp-sibling-"));
    const session = makeSession(root, "sess-acp-sibling");
    const previousBwrap = process.env.KIT_BWRAP;
    const peer = fakeAcpPeer();
    let resolveSiblingExit!: (code: number) => void;
    const siblingExited = new Promise<number>((resolve) => {
      resolveSiblingExit = resolve;
    });
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          opencode: {
            command: ["opencode", "acp"],
            ready: { tcp: "127.0.0.1:4096", timeoutMs: 2000 },
            work: { kind: "acp" },
          },
          metrics: {
            command: ["metrics-sidecar"],
          },
        },
      }),
    );
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    let spawnIndex = 0;
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() => {
        spawnIndex += 1;
        if (spawnIndex === 1) {
          return {
            pid: 33,
            exited: new Promise<number>(() => {}),
            unref: () => {},
            stdin: peer.clientIo.stdin,
            stdout: peer.clientIo.stdout,
            stderr: new Response("").body,
          } as ReturnType<typeof Bun.spawn>;
        }
        return {
          pid: 34,
          exited: siblingExited,
          unref: () => {},
          stdin: { write() {} },
          stdout: new Response("").body,
          stderr: new Response("").body,
        } as ReturnType<typeof Bun.spawn>;
      }) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await startSessionServices(session, {
        allocatePort: async () => server.port,
      });
      const client = getAcpWork(session.id);
      expect(client?.sessionId).toBe("ses_test");
      resolveSiblingExit(0);
      await siblingExited;
      await Bun.sleep(0);
      expect(getAcpWork(session.id)).toBe(client);
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("unregisterAcpWork does not remove a replacement client", () => {
    const oldClient = {
      sessionId: "ses_old",
      prompt: async () => ({
        code: 0,
        stopReason: "end_turn" as const,
        output: "",
      }),
      close() {},
    };
    const replacement = {
      ...oldClient,
      sessionId: "ses_replacement",
    };
    registerAcpWork("sess-replaced", oldClient);
    registerAcpWork("sess-replaced", replacement);
    try {
      unregisterAcpWork("sess-replaced", oldClient);
      expect(getAcpWork("sess-replaced")).toBe(replacement);
    } finally {
      unregisterAcpWork("sess-replaced", replacement);
    }
  });

  test("an initialize timeout aborts service startup while stdout stays open", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-acp-timeout-"));
    const session = makeSession(root, "sess-acp-timeout");
    const previousBwrap = process.env.KIT_BWRAP;
    const peer = fakeAcpPeer({ hangInitialize: true });
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          opencode: {
            command: ["opencode", "acp"],
            ready: { tcp: "127.0.0.1:4096", timeoutMs: 2000 },
            work: { kind: "acp" },
          },
        },
      }),
    );
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 35,
          exited: new Promise<number>(() => {}),
          unref: () => {},
          stdin: peer.clientIo.stdin,
          stdout: peer.clientIo.stdout,
          stderr: new Response("boot\n").body,
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await expect(
        startSessionServices(session, {
          allocatePort: async () => server.port,
          acpHandshakeTimeoutMs: 20,
        }),
      ).rejects.toThrow("ACP request timeout");
      expect(peer.methods).toEqual(["initialize"]);
      expect(peer.ended).toBe(true);
      expect(getAcpWork(session.id)).toBeUndefined();
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("two sessions of the same agent get different ports", async () => {
    const roots = [
      mkdtempSync(join(tmpdir(), "svc-port-a-")),
      mkdtempSync(join(tmpdir(), "svc-port-b-")),
    ];
    const sessions = roots.map((root, i) => makeSession(root, `sess-port-${i}`));
    const previousBwrap = process.env.KIT_BWRAP;
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 12,
          exited: new Promise<number>(() => {}),
          unref: () => {},
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    try {
      for (const session of sessions) {
        // No ready probe: nothing is listening behind the mocked spawn.
        writeFileSync(
          join(session.fs!.homeDir, "services.json"),
          JSON.stringify({
            services: {
              flue: {
                command: ["flue-agent-server"],
                env: { FLUE_LISTEN: "127.0.0.1:3583" },
                work: { kind: "http", url: "http://127.0.0.1:3583/v1/prompt" },
              },
            },
          }),
        );
        await startSessionServices(session);
      }
      const urls = sessions.map(
        (session) =>
          (
            JSON.parse(
              readFileSync(join(session.fs!.homeDir, "services.json"), "utf8"),
            ) as { services: { flue: { work: { url: string } } } }
          ).services.flue.work.url,
      );
      expect(urls[0]).not.toBe(urls[1]);
      for (const url of urls) {
        expect(url).not.toContain(":3583/");
      }
    } finally {
      for (const session of sessions) await stopSessionServices(session);
      spawn.mockRestore();
      kill.mockRestore();
      if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
      else process.env.KIT_BWRAP = previousBwrap;
      for (const root of roots) rmSync(root, { recursive: true, force: true });
    }
  });
});

async function waitUntil(ready: () => boolean, timeoutMs = 1000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!ready()) {
    if (Date.now() >= deadline) {
      throw new Error("timed out waiting for service output");
    }
    await Bun.sleep(10);
  }
}
