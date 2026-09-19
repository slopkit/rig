import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createNixBackend } from "../src/backends/nix.ts";
import type { HarnessRunResult } from "../src/harness-runner.ts";
import { getAttachInfo } from "../src/handlers/sessions.ts";
import { SessionStore } from "../src/sessions.ts";

describe("nix create with initial work", () => {
  let tempRoot: string;
  let previousDataDir: string | undefined;

  beforeEach(() => {
    tempRoot = mkdtempSync(join(tmpdir(), "kit-nix-create-work-"));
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

  test("is running and attachable while the first harness turn is still in flight", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });

    let seenPrompt: string | undefined;
    let finish!: (result: HarnessRunResult) => void;
    const harnessTurn = new Promise<HarnessRunResult>((resolve) => {
      finish = resolve;
    });

    const store = new SessionStore({
      nix: createNixBackend({
        workspaceRoot: tempRoot,
        resolveOutputs: async () => ({ materialize, root }),
        runHarness: async (_session, work) => {
          seenPrompt = work?.prompt;
          return harnessTurn;
        },
      }),
    });

    const created = store.beginCreate({
      name: "agency-dev",
      agent: "test-agent",
      backend: "nix",
      work: { prompt: "review this MR" },
    });
    const settling = store.runCreate(created.id);

    try {
      const deadline = Date.now() + 2000;
      while (store.get(created.id)?.status === "creating" && Date.now() < deadline) {
        await Bun.sleep(10);
      }
      const live = store.get(created.id)!;
      expect(live.status).toBe("running");
      const set = { status: 200 };
      const info = (await getAttachInfo(store, live.id, "https://runtime.test", set)) as {
        live: boolean;
        status: string;
      };
      expect(info.live).toBe(true);
      expect(info.status).toBe("running");

      const promptDeadline = Date.now() + 1000;
      while (seenPrompt === undefined && Date.now() < promptDeadline) {
        await Bun.sleep(5);
      }
      expect(seenPrompt).toBe("review this MR");
    } finally {
      finish({ code: 0, stopReason: "end_turn", output: "ok" });
      expect((await settling).status).toBe("running");
    }
  });
});
