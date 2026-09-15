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
import { createSession } from "../src/handlers/sessions.ts";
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
    writeFileSync(join(materialize, "compose.json"), '{"name":"test-agent"}');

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
    expect(existsSync(join(session.fs!.homeDir, "compose.json"))).toBe(true);
  });

  test("create preserves an explicit workdir", async () => {
    const materialize = join(tempRoot, "materialize");
    const root = join(tempRoot, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });

    const store = new SessionStore({
      nix: createNixBackend({
        workspaceRoot: tempRoot,
        resolveOutputs: async () => ({ materialize, root }),
      }),
    });

    const session = await store.create({
      agent: "test-agent",
      backend: "nix",
      workdir: { kind: "persistent", name: "shared-workdir" },
    });

    expect(session.workdir).toEqual({
      kind: "persistent",
      name: "shared-workdir",
    });
    expect(session.fs?.workdirHostPath).toBe(
      join(process.env.KIT_DATA_DIR!, "workdirs", "shared-workdir"),
    );
  });

  test("handler rejects a missing host workdir before resolving outputs", async () => {
    let resolved = false;
    const store = new SessionStore({
      nix: createNixBackend({
        workspaceRoot: tempRoot,
        resolveOutputs: async () => {
          resolved = true;
          throw new Error("outputs should not be resolved");
        },
      }),
    });
    const set = { status: 200 };

    const result = await createSession(
      store,
      {
        agent: "test-agent",
        backend: "nix",
        workdir: { kind: "host", path: join(tempRoot, "missing") },
      },
      set,
    );

    expect(set.status).toBe(400);
    expect(result).toEqual({
      error: `host workdir does not exist: ${join(tempRoot, "missing")}`,
    });
    expect(resolved).toBe(false);
  });

  test("handler rejects malformed workdir specs before resolving outputs", async () => {
    const malformedWorkdirs = [
      { kind: "unsupported" },
      { kind: "host" },
      { kind: "host", path: tempRoot, extra: true },
      { kind: "clone" },
      { kind: "clone", url: "https://example.com/repo.git", ref: 42 },
      { kind: "clone", url: "https://example.com/repo.git", extra: true },
      { kind: "persistent" },
      { kind: "persistent", name: "shared", extra: true },
    ];

    for (const workdir of malformedWorkdirs) {
      let resolved = false;
      const store = new SessionStore({
        nix: createNixBackend({
          workspaceRoot: tempRoot,
          resolveOutputs: async () => {
            resolved = true;
            throw new Error("outputs should not be resolved");
          },
        }),
      });
      const set = { status: 200 };

      const result = await createSession(
        store,
        {
          agent: "test-agent",
          backend: "nix",
          workdir: workdir as never,
        },
        set,
      );

      expect(set.status).toBe(400);
      expect(result).toEqual({ error: "invalid workdir" });
      expect(resolved).toBe(false);
    }
  });
});
