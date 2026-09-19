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
import { createAcpBridge } from "../src/acp.ts";
import { SessionStore, setActiveSessionStore } from "../src/sessions.ts";
import { upsertSessionRow } from "../src/session-db.ts";
import { createNixBackend } from "../src/backends/nix.ts";
import type { SessionRecord } from "../src/backends/types.ts";
import { enqueueSessionTurn } from "../src/session-turn.ts";

describe("SessionStore recover", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-recover-"));
    process.env.RIG_DATA_DIR = dataDir;
  });
  afterEach(() => {
    delete process.env.RIG_DATA_DIR;
    rmSync(dataDir, { recursive: true, force: true });
    setActiveSessionStore(undefined);
  });

  function row(record: SessionRecord, turnState: "idle" | "in_flight" = "idle") {
    upsertSessionRow({ record, turnState }, dataDir);
  }

  test("running and idle come back; stopped does not start", async () => {
    const root = join(dataDir, "root");
    mkdirSync(root, { recursive: true });
    row({
      id: "run1",
      name: "live",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: join(dataDir, "sessions/run1/home"),
        workdirHostPath: join(dataDir, "workdirs/run1"),
        rootStorePath: root,
      },
    });
    mkdirSync(join(dataDir, "sessions/run1/home"), { recursive: true });
    row({
      id: "dead1",
      name: "dead",
      agent: "test-agent",
      backend: "nix",
      status: "stopped",
      createdAt: "2026-09-19T00:00:00.000Z",
    });

    const store = new SessionStore(
      { nix: createNixBackend({ workspaceRoot: dataDir }) },
      { persist: true, dataDir },
    );
    setActiveSessionStore(store);
    expect(store.getByName("live")?.status).toBe("running");
    expect(store.getByName("dead")?.status).toBe("stopped");
    await store.recover();
    expect(store.getByName("live")?.status).toBe("running");
    expect(store.getByName("dead")?.status).toBe("stopped");
  });

  test("replays only in_flight work", async () => {
    const prompts: string[] = [];
    const nix = createNixBackend({
      workspaceRoot: dataDir,
      resolveOutputs: async () => ({
        materialize: join(dataDir, "mat"),
        root: join(dataDir, "root"),
      }),
      runHarness: async (_s, work) => {
        prompts.push(work?.prompt ?? "");
        return { code: 0, stopReason: "end_turn", output: "ok" };
      },
    });
    mkdirSync(join(dataDir, "mat"), { recursive: true });
    mkdirSync(join(dataDir, "root"), { recursive: true });
    mkdirSync(join(dataDir, "sessions/a/home"), { recursive: true });
    mkdirSync(join(dataDir, "sessions/b/home"), { recursive: true });
    row(
      {
        id: "a",
        name: "replay",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: "2026-09-19T00:00:00.000Z",
        work: { prompt: "again" },
        fs: {
          homeDir: join(dataDir, "sessions/a/home"),
          workdirHostPath: join(dataDir, "w/a"),
          rootStorePath: join(dataDir, "root"),
        },
      },
      "in_flight",
    );
    row(
      {
        id: "b",
        name: "done",
        agent: "test-agent",
        backend: "nix",
        status: "running",
        createdAt: "2026-09-19T00:00:00.000Z",
        work: { prompt: "old" },
        fs: {
          homeDir: join(dataDir, "sessions/b/home"),
          workdirHostPath: join(dataDir, "w/b"),
          rootStorePath: join(dataDir, "root"),
        },
      },
      "idle",
    );
    const store = new SessionStore({ nix }, { persist: true, dataDir });
    setActiveSessionStore(store);
    await store.recover();
    const deadline = Date.now() + 2000;
    while (prompts.length === 0 && Date.now() < deadline) await Bun.sleep(10);
    expect(prompts).toEqual(["again"]);
    expect(store.getTurnState("a")).toBe("idle");
  });

  test("persists and replays the latest in_flight prompt", async () => {
    const home = join(dataDir, "sessions/latest/home");
    const root = join(dataDir, "root");
    mkdirSync(home, { recursive: true });
    mkdirSync(root, { recursive: true });
    row({
      id: "latest",
      name: "latest",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      work: { prompt: "create-time prompt" },
      fs: {
        homeDir: home,
        workdirHostPath: join(dataDir, "w/latest"),
        rootStorePath: root,
      },
    });

    const firstStore = new SessionStore(
      { nix: createNixBackend({ workspaceRoot: dataDir }) },
      { persist: true, dataDir },
    );
    setActiveSessionStore(firstStore);
    let turnStarted!: () => void;
    const started = new Promise<void>((resolve) => {
      turnStarted = resolve;
    });
    let releaseTurn!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseTurn = resolve;
    });
    const interruptedTurn = enqueueSessionTurn(
      firstStore.get("latest")!,
      { prompt: "post-create prompt" },
      {
        bridge: createAcpBridge(),
        runHarness: async () => {
          turnStarted();
          await held;
          return { code: 0, stopReason: "end_turn", output: "ok" };
        },
      },
    );
    await started;

    const replayed: string[] = [];
    const reloaded = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          runHarness: async (_session, work) => {
            replayed.push(work?.prompt ?? "");
            return { code: 0, stopReason: "end_turn", output: "ok" };
          },
        }),
      },
      { persist: true, dataDir },
    );
    expect(reloaded.getTurnState("latest")).toBe("in_flight");
    expect(reloaded.get("latest")?.work?.prompt).toBe("post-create prompt");

    releaseTurn();
    await interruptedTurn;
    setActiveSessionStore(reloaded);
    await reloaded.recover();
    const deadline = Date.now() + 2000;
    while (replayed.length === 0 && Date.now() < deadline) await Bun.sleep(10);
    expect(replayed).toEqual(["post-create prompt"]);
  });

  test("missing home on a running row becomes failed", async () => {
    row({
      id: "gone",
      name: "gone",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: join(dataDir, "sessions/gone/home"),
        workdirHostPath: join(dataDir, "w"),
        rootStorePath: join(dataDir, "root"),
      },
    });
    const store = new SessionStore(
      { nix: createNixBackend({ workspaceRoot: dataDir }) },
      { persist: true, dataDir },
    );
    await store.recover();
    expect(store.get("gone")?.status).toBe("failed");
  });

  test("creating without fs retries create", async () => {
    const materialize = join(dataDir, "mat");
    const root = join(dataDir, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });
    row({
      id: "c1",
      name: "creating",
      agent: "test-agent",
      backend: "nix",
      status: "creating",
      createdAt: "2026-09-19T00:00:00.000Z",
      work: { prompt: "first" },
    });
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          resolveOutputs: async () => ({ materialize, root }),
          runHarness: async () => ({
            code: 0,
            stopReason: "end_turn",
            output: "ok",
          }),
        }),
      },
      { persist: true, dataDir },
    );
    setActiveSessionStore(store);
    await store.recover();
    expect(store.getByName("creating")?.status).toBe("running");
    expect(store.getByName("creating")?.fs?.homeDir).toBeTruthy();
  });

  test("creating with stale fs and missing home retries full create", async () => {
    const materialize = join(dataDir, "mat");
    const root = join(dataDir, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });
    const missingHome = join(dataDir, "sessions/c-missing/home");
    row({
      id: "c-missing",
      name: "creating-missing-home",
      agent: "test-agent",
      backend: "nix",
      status: "creating",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: missingHome,
        workdirHostPath: join(dataDir, "w"),
        rootStorePath: root,
      },
    });
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          resolveOutputs: async () => ({ materialize, root }),
        }),
      },
      { persist: true, dataDir },
    );

    await store.recover();

    expect(store.get("c-missing")?.status).toBe("running");
    expect(existsSync(store.get("c-missing")?.fs?.homeDir ?? "")).toBe(true);
  });

  test("creating with fs does not rematerialize", async () => {
    const home = join(dataDir, "sessions/c2/home");
    mkdirSync(home, { recursive: true });
    writeFileSync(join(home, "keep-me"), "yes");
    const materialize = join(dataDir, "mat");
    mkdirSync(materialize, { recursive: true });
    writeFileSync(join(materialize, "keep-me"), "NO");
    const root = join(dataDir, "root");
    mkdirSync(root, { recursive: true });
    row({
      id: "c2",
      name: "partial",
      agent: "test-agent",
      backend: "nix",
      status: "creating",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: home,
        workdirHostPath: join(dataDir, "w"),
        rootStorePath: root,
      },
    });
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          resolveOutputs: async () => ({ materialize, root }),
        }),
      },
      { persist: true, dataDir },
    );
    await store.recover();
    expect(store.get("c2")?.status).toBe("running");
    expect(await Bun.file(join(home, "keep-me")).text()).toBe("yes");
  });

  test("whenReady stays pending until recover finishes that session", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    mkdirSync(join(dataDir, "mat"), { recursive: true });
    mkdirSync(join(dataDir, "root"), { recursive: true });
    row({
      id: "wait1",
      name: "wait",
      agent: "test-agent",
      backend: "nix",
      status: "creating",
      createdAt: "2026-09-19T00:00:00.000Z",
    });
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          resolveOutputs: async () => {
            await gate;
            return {
              materialize: join(dataDir, "mat"),
              root: join(dataDir, "root"),
            };
          },
        }),
      },
      { persist: true, dataDir },
    );
    let waited = false;
    const waiting = store.whenReady("wait1").then(() => {
      waited = true;
    });
    const recoverP = store.recover();
    await Bun.sleep(20);
    expect(waited).toBe(false);
    release();
    await recoverP;
    await waiting;
    expect(waited).toBe(true);
  });

  test("start failure is persisted and does not reject recover", async () => {
    const home = join(dataDir, "sessions/bad/home");
    mkdirSync(home, { recursive: true });
    writeFileSync(join(home, "mcp.json"), "{");
    row({
      id: "bad",
      name: "bad",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: home,
        workdirHostPath: join(dataDir, "w"),
        rootStorePath: join(dataDir, "root"),
      },
    });
    const store = new SessionStore(
      { nix: createNixBackend({ workspaceRoot: dataDir }) },
      { persist: true, dataDir },
    );

    await expect(store.recover()).resolves.toBeUndefined();
    expect(store.get("bad")?.status).toBe("failed");
    expect(store.get("bad")?.error).toBeTruthy();

    const reloaded = new SessionStore(
      { nix: createNixBackend({ workspaceRoot: dataDir }) },
      { persist: true, dataDir },
    );
    expect(reloaded.get("bad")?.status).toBe("failed");
    expect(reloaded.get("bad")?.error).toBeTruthy();
  });

  test("recovers at most four sessions concurrently", async () => {
    let active = 0;
    let maxActive = 0;
    const releases: Array<() => void> = [];
    const nix = {
      id: "nix" as const,
      async create(spec: {
        id: string;
        name?: string;
        agent: string;
        backend: "nix" | "firecracker";
        work?: { prompt?: string; event?: unknown };
        workdir?: SessionRecord["workdir"];
      }): Promise<SessionRecord> {
        active += 1;
        maxActive = Math.max(maxActive, active);
        await new Promise<void>((resolve) => releases.push(resolve));
        active -= 1;
        return {
          ...spec,
          status: "running",
          createdAt: "2026-09-19T00:00:00.000Z",
        };
      },
    };
    for (let index = 0; index < 5; index += 1) {
      row({
        id: `pool-${index}`,
        agent: "test-agent",
        backend: "nix",
        status: "creating",
        createdAt: "2026-09-19T00:00:00.000Z",
      });
    }
    const store = new SessionStore({ nix }, { persist: true, dataDir });
    const recovering = store.recover();
    const deadline = Date.now() + 2000;
    while (releases.length < 4 && Date.now() < deadline) await Bun.sleep(10);
    expect(releases).toHaveLength(4);
    expect(maxActive).toBe(4);
    releases.splice(0).forEach((release) => release());
    while (releases.length === 0 && Date.now() < deadline) await Bun.sleep(10);
    expect(releases).toHaveLength(1);
    releases[0]!();
    await recovering;
    expect(maxActive).toBe(4);
  });
});
