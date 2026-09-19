import { afterEach, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createNixBackend } from "../src/backends/nix.ts";
import * as processes from "../src/session-processes.ts";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("nix create persists fs before start", () => {
  let tempRoot: string;
  let previousDataDir: string | undefined;

  beforeEach(() => {
    tempRoot = mkdtempSync(join(tmpdir(), "kit-nix-create-fs-persist-"));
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

  test("fs is on the sqlite row before create returns", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });

    let releaseStart!: () => void;
    const startHeld = new Promise<void>((resolve) => {
      releaseStart = resolve;
    });
    const spy = spyOn(processes, "startSessionProcesses").mockImplementation(
      async () => {
        await startHeld;
      },
    );

    const dataDir = join(tempRoot, "data");
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: tempRoot,
          resolveOutputs: async () => ({ materialize, root }),
        }),
      },
      { persist: true, dataDir },
    );
    const created = store.beginCreate({
      name: "fs1",
      agent: "test-agent",
      backend: "nix",
    });
    const settling = store.runCreate(created.id);

    try {
      const deadline = Date.now() + 2000;
      let homeDir: string | undefined;
      while (Date.now() < deadline) {
        const peek = new SessionStore(
          { nix: createTestNixBackend() },
          { persist: true, dataDir },
        );
        homeDir = peek.get(created.id)?.fs?.homeDir;
        if (homeDir) break;
        await Bun.sleep(10);
      }
      expect(homeDir).toContain("/sessions/");
    } finally {
      releaseStart();
      const settled = await settling;
      spy.mockRestore();
      expect(settled.fs?.homeDir).toContain("/sessions/");
      const reloaded = new SessionStore(
        { nix: createTestNixBackend() },
        { persist: true, dataDir },
      );
      expect(reloaded.get(created.id)?.fs?.homeDir).toBe(settled.fs?.homeDir);
    }
  });

  test("failed create keeps fs on the sqlite row after start throws", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });

    const spy = spyOn(processes, "startSessionProcesses").mockImplementation(
      async () => {
        throw new Error("start boom");
      },
    );

    const dataDir = join(tempRoot, "data");
    try {
      const store = new SessionStore(
        {
          nix: createNixBackend({
            workspaceRoot: tempRoot,
            resolveOutputs: async () => ({ materialize, root }),
          }),
        },
        { persist: true, dataDir },
      );
      const created = store.beginCreate({
        name: "fs-fail",
        agent: "test-agent",
        backend: "nix",
      });
      const settled = await store.runCreate(created.id);
      expect(settled.status).toBe("failed");
      expect(settled.error).toBe("start boom");
      expect(settled.fs?.homeDir).toContain("/sessions/");

      const reloaded = new SessionStore(
        { nix: createTestNixBackend() },
        { persist: true, dataDir },
      );
      const row = reloaded.get(created.id);
      expect(row?.status).toBe("failed");
      expect(row?.error).toBe("start boom");
      expect(row?.fs?.homeDir).toBe(settled.fs?.homeDir);
    } finally {
      spy.mockRestore();
    }
  });
});

