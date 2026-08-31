import { afterEach, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createNixBackend } from "../src/backends/nix.ts";
import type { SessionRecord } from "../src/backends/types.ts";
import {
  startSessionProcesses,
  stopSessionProcesses,
} from "../src/session-processes.ts";
import { SessionStore } from "../src/sessions.ts";

describe("session processes", () => {
  let tempRoot: string;
  let previousBwrap: string | undefined;
  let previousDataDir: string | undefined;

  beforeEach(() => {
    tempRoot = mkdtempSync(join(tmpdir(), "kit-session-processes-"));
    previousBwrap = process.env.KIT_BWRAP;
    previousDataDir = process.env.KIT_DATA_DIR;
    process.env.KIT_BWRAP = "/test/bin/bwrap";
    process.env.KIT_DATA_DIR = join(tempRoot, "data");
  });

  afterEach(() => {
    if (previousBwrap === undefined) delete process.env.KIT_BWRAP;
    else process.env.KIT_BWRAP = previousBwrap;
    if (previousDataDir === undefined) delete process.env.KIT_DATA_DIR;
    else process.env.KIT_DATA_DIR = previousDataDir;
    rmSync(tempRoot, { recursive: true, force: true });
  });

  test("starts configured MCP servers through bwrap with the session home bind", async () => {
    const session = makeSession(tempRoot);
    writeFileSync(
      join(session.fs!.homeDir, "mcp.json"),
      JSON.stringify({
        mcpServers: {
          smoke: { command: "/bin/mcp-smoke", args: ["--stdio"] },
        },
      }),
    );

    let unrefCalled = false;
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 4242,
          unref: () => {
            unrefCalled = true;
          },
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);

    try {
      await startSessionProcesses(session);

      expect(spawn).toHaveBeenCalledTimes(1);
      const argv = spawn.mock.calls[0]![0] as string[];
      expect(argv[0]).toBe("/test/bin/bwrap");
      const homeBind = argv.findIndex(
        (arg, index) =>
          arg === "--bind" &&
          argv[index + 1] === session.fs!.homeDir &&
          argv[index + 2] === "/home/agent",
      );
      expect(homeBind).toBeGreaterThan(-1);
      expect(argv.slice(-2)).toEqual(["/bin/mcp-smoke", "--stdio"]);
      expect(argv).not.toEqual(["/bin/mcp-smoke", "--stdio"]);
      expect(unrefCalled).toBe(true);
    } finally {
      await stopSessionProcesses(session);
      spawn.mockRestore();
      kill.mockRestore();
    }
  });

  test("stop kills PIDs started for the session", async () => {
    const session = makeSession(tempRoot);
    writeFileSync(
      join(session.fs!.homeDir, "mcp.json"),
      JSON.stringify({
        mcpServers: {
          smoke: { command: "/bin/mcp-smoke", args: [] },
        },
      }),
    );
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 4343,
          unref: () => {},
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);

    try {
      await startSessionProcesses(session);
      await stopSessionProcesses(session);

      expect(kill).toHaveBeenCalledWith(4343, "SIGTERM");
    } finally {
      spawn.mockRestore();
      kill.mockRestore();
    }
  });

  test("nix session creation starts MCP processes and stop terminates them", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });
    writeFileSync(
      join(materialize, "mcp.json"),
      JSON.stringify({
        mcpServers: {
          smoke: { command: "/bin/mcp-smoke", args: [] },
        },
      }),
    );
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 4444,
          unref: () => {},
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    const kill = spyOn(process, "kill").mockImplementation(() => true);
    const store = new SessionStore({
      nix: createNixBackend({
        workspaceRoot: tempRoot,
        resolveOutputs: async () => ({ materialize, root }),
      }),
    });

    try {
      const session = await store.create({
        agent: "test-agent",
        backend: "nix",
      });
      expect(spawn).toHaveBeenCalledTimes(1);

      await store.stop(session.id);
      expect(kill).toHaveBeenCalledWith(4444, "SIGTERM");
    } finally {
      spawn.mockRestore();
      kill.mockRestore();
    }
  });
});

function makeSession(tempRoot: string): SessionRecord {
  const homeDir = join(tempRoot, "home");
  const workdirHostPath = join(tempRoot, "workdir");
  const rootStorePath = join(tempRoot, "root");
  mkdirSync(homeDir, { recursive: true });
  mkdirSync(workdirHostPath, { recursive: true });
  mkdirSync(rootStorePath, { recursive: true });

  return {
    id: "session-1",
    agent: "test-agent",
    backend: "nix",
    status: "running",
    createdAt: "2026-08-31T00:00:00.000Z",
    fs: { homeDir, workdirHostPath, rootStorePath },
  };
}
