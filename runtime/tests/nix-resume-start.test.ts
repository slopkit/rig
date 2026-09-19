import { afterEach, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createNixBackend } from "../src/backends/nix.ts";
import * as processes from "../src/session-processes.ts";
import { sessionHasProcesses } from "../src/session-processes.ts";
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

  test("resume with empty pid map calls startSessionProcesses", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });

    const calls: string[] = [];
    const spy = spyOn(processes, "startSessionProcesses").mockImplementation(
      async (session) => {
        calls.push(session.id);
      },
    );

    try {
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
      await store.stop(s.id);
      expect(sessionHasProcesses(s.id)).toBe(false);
      await store.resume(s.id);
      expect(calls).toContain(s.id);
      expect(calls.length).toBeGreaterThanOrEqual(2);
    } finally {
      spy.mockRestore();
    }
  });
});
