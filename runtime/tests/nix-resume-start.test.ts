import { afterEach, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createNixBackend } from "../src/backends/nix.ts";
import type { SessionRecord } from "../src/backends/types.ts";
import * as processes from "../src/session-processes.ts";
import { sessionHasProcesses } from "../src/session-processes.ts";
import { stopSessionServices } from "../src/session-services.ts";
import { SessionStore } from "../src/sessions.ts";

describe("nix resume starts", () => {
  let tempRoot: string;
  let previousDataDir: string | undefined;

  beforeEach(() => {
    tempRoot = mkdtempSync(join(tmpdir(), "kit-nix-resume-start-"));
    previousDataDir = process.env.KIT_DATA_DIR;
    process.env.KIT_DATA_DIR = join(tempRoot, "data");
  });

  afterEach(() => {
    if (previousDataDir === undefined) {
      delete process.env.KIT_DATA_DIR;
    } else {
      process.env.KIT_DATA_DIR = previousDataDir;
    }
    rmSync(tempRoot, { recursive: true, force: true });
  });

  test("resume from idle with empty pid map calls startSessionProcesses", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });

    const dataDir = join(tempRoot, "data");
    const backend = createNixBackend({
      workspaceRoot: tempRoot,
      resolveOutputs: async () => ({ materialize, root }),
    });
    const store = new SessionStore(
      { nix: backend },
      { persist: true, dataDir },
    );
    const s = await store.create({
      name: "n1",
      agent: "test-agent",
      backend: "nix",
    });
    await processes.stopSessionProcesses(s);
    await stopSessionServices(s);
    expect(sessionHasProcesses(s.id)).toBe(false);
    await store.suspend(s.id);

    const calls: string[] = [];
    const spy = spyOn(processes, "startSessionProcesses").mockImplementation(
      async (session) => {
        calls.push(session.id);
      },
    );
    try {
      const resumed = await store.resume(s.id);
      expect(resumed.status).toBe("running");
      expect(calls).toContain(s.id);
    } finally {
      spy.mockRestore();
    }
  });

  test("resume from stopped, failed, or creating throws", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });
    const backend = createNixBackend({
      workspaceRoot: tempRoot,
      resolveOutputs: async () => ({ materialize, root }),
    });
    const base: SessionRecord = {
      id: "s1",
      name: "n1",
      agent: "test-agent",
      backend: "nix",
      status: "stopped",
      createdAt: "2026-09-19T12:00:00.000Z",
      fs: {
        homeDir: join(tempRoot, "home"),
        workdirHostPath: join(tempRoot, "workdir"),
        rootStorePath: root,
      },
    };
    mkdirSync(base.fs!.homeDir, { recursive: true });
    mkdirSync(base.fs!.workdirHostPath, { recursive: true });
    await expect(backend.resume!(base)).rejects.toThrow(/stopped/);
    await expect(
      backend.resume!({ ...base, status: "failed" }),
    ).rejects.toThrow(/failed/);
    await expect(
      backend.resume!({ ...base, status: "creating" }),
    ).rejects.toThrow(/creating/);
  });
});
