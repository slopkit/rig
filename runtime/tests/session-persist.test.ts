import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("SessionStore persist", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-store-persist-"));
  });
  afterEach(() => {
    rmSync(dataDir, { recursive: true, force: true });
  });

  test("second store loads the first store's sessions", async () => {
    const a = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const s = await a.create({
      name: "review-mr-42",
      agent: "devops",
      backend: "nix",
      work: { prompt: "review" },
    });
    a.setProgress(s.id, "downloading"); // must not be required to persist
    const b = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const loaded = b.getByName("review-mr-42");
    expect(loaded?.id).toBe(s.id);
    expect(loaded?.status).toBe("running");
    expect(loaded?.agent).toBe("devops");
    expect(loaded?.work?.prompt).toBe("review");
    expect(loaded?.progress).toBeUndefined();
  });

  test("delete removes the sqlite row", async () => {
    const a = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const s = await a.create({ name: "gone", agent: "devops", backend: "nix" });
    await a.delete(s.id);
    const b = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    expect(b.getByName("gone")).toBeUndefined();
    expect(b.list()).toEqual([]);
  });

  test("without persist, a new store is empty", async () => {
    const a = new SessionStore({ nix: createTestNixBackend() });
    await a.create({ name: "ephemeral", agent: "devops", backend: "nix" });
    const b = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    expect(b.getByName("ephemeral")).toBeUndefined();
  });
});
