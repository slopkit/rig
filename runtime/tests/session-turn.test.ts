import { describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createAcpBridge } from "../src/acp.ts";
import type { SessionRecord } from "../src/backends/types.ts";
import { enqueueSessionTurn } from "../src/session-turn.ts";
import { SessionStore, setActiveSessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

function sampleSession(overrides: Partial<SessionRecord> = {}): SessionRecord {
  return {
    id: "sess-1",
    name: "review-mr-42",
    agent: "devops",
    backend: "nix",
    status: "running",
    createdAt: new Date().toISOString(),
    attachUrl: "/v1/sessions/sess-1/attach",
    acpUrl: "/v1/sessions/sess-1/acp",
    ...overrides,
  };
}

describe("enqueueSessionTurn", () => {
  test("fills empty error output with a process exit line", async () => {
    const bridge = createAcpBridge();
    const result = await enqueueSessionTurn(
      sampleSession(),
      { prompt: "go" },
      {
        bridge,
        runHarness: async () => ({
          code: 137,
          stopReason: "error",
          output: "",
        }),
      },
    );
    expect(result.output).toBe(
      "agent process exited with status code 137 (SIGKILL)",
    );
    const blob = JSON.stringify(
      bridge.transcript("sess-1").map((u) => u.update),
    );
    expect(blob).toContain("go");
    expect(blob).toContain(
      "agent process exited with status code 137 (SIGKILL)",
    );
  });

  test("keeps a harness error body", async () => {
    const bridge = createAcpBridge();
    const result = await enqueueSessionTurn(
      sampleSession(),
      { prompt: "go" },
      {
        bridge,
        runHarness: async () => ({
          code: 1,
          stopReason: "error",
          output: "work POST to http://127.0.0.1:1/v1/prompt failed: timeout",
        }),
      },
    );
    expect(result.output).toBe(
      "work POST to http://127.0.0.1:1/v1/prompt failed: timeout",
    );
  });

  test("leaves empty end_turn output empty", async () => {
    const bridge = createAcpBridge();
    const result = await enqueueSessionTurn(
      sampleSession(),
      { prompt: "go" },
      {
        bridge,
        runHarness: async () => ({
          code: 0,
          stopReason: "end_turn",
          output: "",
        }),
      },
    );
    expect(result.output).toBe("");
  });

  test("names an unknown exit code with the number only", async () => {
    const bridge = createAcpBridge();
    const result = await enqueueSessionTurn(
      sampleSession(),
      { prompt: "go" },
      {
        bridge,
        runHarness: async () => ({
          code: 1,
          stopReason: "error",
          output: "   ",
        }),
      },
    );
    expect(result.output).toBe("agent process exited with status code 1");
  });

  test("records the user chunk when the turn starts, not when it is queued", async () => {
    const bridge = createAcpBridge();
    const session = sampleSession();
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const first = enqueueSessionTurn(
      session,
      { prompt: "first" },
      {
        bridge,
        runHarness: async () => {
          await firstGate;
          return { code: 0, stopReason: "end_turn", output: "a" };
        },
      },
    );
    const second = enqueueSessionTurn(
      session,
      { prompt: "second" },
      {
        bridge,
        runHarness: async () => ({
          code: 0,
          stopReason: "end_turn",
          output: "b",
        }),
      },
    );
    await Bun.sleep(20);
    const early = JSON.stringify(
      bridge.transcript(session.id).map((u) => u.update),
    );
    expect(early).toContain("first");
    expect(early).not.toContain("second");
    releaseFirst();
    await Promise.all([first, second]);
    const later = JSON.stringify(
      bridge.transcript(session.id).map((u) => u.update),
    );
    expect(later).toContain("second");
  });

  test("does not dump streamed updates again on complete", async () => {
    const bridge = createAcpBridge();
    const chunk = {
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "Hel" },
    };
    await enqueueSessionTurn(
      sampleSession(),
      { prompt: "say hello" },
      {
        bridge,
        runHarness: async (_session, _work, deps) => {
          deps?.onUpdate?.(chunk);
          return {
            code: 0,
            stopReason: "end_turn",
            output: "Hel",
            updates: [chunk],
            streamedUpdates: true,
          };
        },
      },
    );
    const texts = bridge.transcript("sess-1").map((u) => JSON.stringify(u.update));
    expect(texts.filter((t) => t.includes("Hel"))).toHaveLength(1);
  });

  test("marks the active store in_flight then idle", async () => {
    const dataDir = mkdtempSync(join(tmpdir(), "rig-turn-"));
    const store = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    setActiveSessionStore(store);
    const session = await store.create({
      name: "t1",
      agent: "devops",
      backend: "nix",
      work: { prompt: "go" },
    });
    let during: string | undefined;
    const bridge = createAcpBridge();
    await enqueueSessionTurn(session, { prompt: "go" }, {
      bridge,
      runHarness: async () => {
        during = store.getTurnState(session.id);
        return { code: 0, stopReason: "end_turn", output: "ok" };
      },
    });
    expect(during).toBe("in_flight");
    expect(store.getTurnState(session.id)).toBe("idle");
    const reloaded = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    expect(reloaded.getTurnState(session.id)).toBe("idle");
    setActiveSessionStore(undefined);
    rmSync(dataDir, { recursive: true, force: true });
  });
});
