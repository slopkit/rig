import { describe, expect, test } from "bun:test";
import { handleAcpRequest, createAcpBridge, type RunHarnessFn } from "../src/acp.ts";
import type { SessionRecord } from "../src/backends/types.ts";

const stubHarness: RunHarnessFn = async (_session, work) => ({
  code: 0,
  stopReason: "end_turn",
  output: `flue ran: ${work?.prompt ?? ""}`,
});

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
    work: { prompt: "review this MR" },
    ...overrides,
  };
}

describe("ACP bridge", () => {
  test("initialize returns protocol version", async () => {
    const bridge = createAcpBridge();
    const res = await handleAcpRequest(bridge, sampleSession(), {
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: { protocolVersion: 1 },
    }, stubHarness);
    expect(res.error).toBeUndefined();
    expect(res.result).toMatchObject({
      protocolVersion: 1,
      agentCapabilities: expect.any(Object),
    });
  });

  test("session/new returns session id and replays initial work as update", async () => {
    const bridge = createAcpBridge();
    const session = sampleSession();
    await handleAcpRequest(bridge, session, {
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {},
    }, stubHarness);
    const res = await handleAcpRequest(bridge, session, {
      jsonrpc: "2.0",
      id: 2,
      method: "session/new",
      params: {},
    }, stubHarness);
    expect(res.result).toMatchObject({ sessionId: "sess-1" });
    const result = res.result as { updates: unknown[] };
    expect(result.updates.some((u) => JSON.stringify(u).includes("review this MR"))).toBe(true);
  });

  test("unknown method returns JSON-RPC error", async () => {
    const bridge = createAcpBridge();
    const res = await handleAcpRequest(bridge, sampleSession(), {
      jsonrpc: "2.0",
      id: 9,
      method: "nope",
      params: {},
    }, stubHarness);
    expect(res.error?.code).toBe(-32601);
  });

  test("session/prompt runs the harness and does not return the stub string", async () => {
    const bridge = createAcpBridge();
    const res = await handleAcpRequest(bridge, sampleSession(), {
      jsonrpc: "2.0",
      id: 3,
      method: "session/prompt",
      params: { prompt: "do the work" },
    }, stubHarness);
    expect(res.error).toBeUndefined();
    const result = res.result as { stopReason: string; updates: unknown[] };
    expect(result.stopReason).toBe("end_turn");
    const blob = JSON.stringify(result.updates);
    expect(blob).toContain("flue ran: do the work");
    expect(blob).not.toContain("harness bridge stub");
  });

  test("session/load replays the full transcript after later prompts", async () => {
    const bridge = createAcpBridge();
    const session = sampleSession({ work: undefined });
    await handleAcpRequest(bridge, session, {
      jsonrpc: "2.0",
      id: 1,
      method: "session/prompt",
      params: { prompt: "first" },
    }, stubHarness);
    await handleAcpRequest(bridge, session, {
      jsonrpc: "2.0",
      id: 2,
      method: "session/prompt",
      params: { prompt: "second" },
    }, stubHarness);
    const load = await handleAcpRequest(bridge, session, {
      jsonrpc: "2.0",
      id: 3,
      method: "session/load",
      params: {},
    }, stubHarness);
    expect(load.error).toBeUndefined();
    const blob = JSON.stringify((load.result as { updates: unknown[] }).updates);
    expect(blob).toContain("first");
    expect(blob).toContain("second");
    expect(blob).toContain("flue ran: first");
    expect(blob).toContain("flue ran: second");
  });

  test("pushUpdate mirrors into the session log store", async () => {
    const { createSessionLogStore } = await import("../src/session-logs.ts");
    const logs = createSessionLogStore();
    const bridge = createAcpBridge({ logs });
    bridge.pushUpdate("sess-1", {
      sessionUpdate: "user_message_chunk",
      content: { type: "text", text: "hello" },
    });
    expect(logs.backlog("sess-1", "session").map((f) => f.text)).toEqual([
      "› hello",
    ]);
    expect(logs.backlog("sess-1", "session")[0]?.kind).toBe("user");
  });

  test("pushUpdate stores tool_call as a structured session part", async () => {
    const { createSessionLogStore } = await import("../src/session-logs.ts");
    const logs = createSessionLogStore();
    const bridge = createAcpBridge({ logs });
    bridge.pushUpdate("sess-1", {
      sessionUpdate: "tool_call",
      toolCallId: "call_1",
      title: "Read file",
      status: "in_progress",
      rawInput: { path: "/tmp/x" },
    });
    const frame = logs.backlog("sess-1", "session")[0];
    expect(frame?.kind).toBe("tool");
    expect(frame?.tool).toMatchObject({
      id: "call_1",
      name: "Read file",
      state: "input-available",
      input: { path: "/tmp/x" },
    });
  });

  test("recordSessionTurn stores real output and skips the ready stub on load", async () => {
    const { createSessionLogStore } = await import("../src/session-logs.ts");
    const { recordSessionTurn } = await import("../src/acp.ts");
    const logs = createSessionLogStore();
    const bridge = createAcpBridge({ logs });
    const session = sampleSession({
      work: { prompt: "split the spec" },
    });
    recordSessionTurn(bridge, session.id, "split the spec", "opened task MR !2");

    const load = await handleAcpRequest(bridge, session, {
      jsonrpc: "2.0",
      id: 1,
      method: "session/load",
      params: {},
    }, stubHarness);
    expect(load.error).toBeUndefined();
    const updates = (load.result as { updates: unknown[] }).updates;
    const blob = JSON.stringify(updates);
    expect(blob).toContain("split the spec");
    expect(blob).toContain("opened task MR !2");
    expect(blob).not.toContain("ready for agent");
    expect(logs.backlog(session.id, "session").map((f) => f.text)).toEqual([
      "› split the spec",
      "opened task MR !2",
    ]);
  });
});
