import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import {
  existsSync,
  mkdtempSync,
  mkdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createNixBackend } from "../src/backends/nix.ts";
import { SessionStore } from "../src/sessions.ts";

describe("nix session filesystem", () => {
  let tempRoot: string;
  let previousDataDir: string | undefined;

  beforeEach(() => {
    tempRoot = mkdtempSync(join(tmpdir(), "kit-nix-session-"));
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

  test("create seeds the session home and pins the agent root", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });
    writeFileSync(join(materialize, "stack.json"), '{"name":"test-agent"}');

    const backend = createNixBackend({
      workspaceRoot: tempRoot,
      resolveOutputs: async (agent) => {
        expect(agent).toBe("test-agent");
        return { materialize, root };
      },
    });
    const store = new SessionStore({ nix: backend });

    const session = await store.create({
      agent: "test-agent",
      backend: "nix",
    });

    expect(session.workdir).toEqual({
      kind: "persistent",
      name: session.id,
    });
    expect(session.fs?.rootStorePath).toBe(root);
    expect(existsSync(join(session.fs!.homeDir, "stack.json"))).toBe(true);
  });
});
