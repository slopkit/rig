import { describe, expect, test } from "bun:test";
import { handleAcpRequest, createAcpBridge } from "../src/acp.ts";
import type { SessionRecord } from "../src/backends/types.ts";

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
    });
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
    });
    const res = await handleAcpRequest(bridge, session, {
      jsonrpc: "2.0",
      id: 2,
      method: "session/new",
      params: {},
    });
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
    });
    expect(res.error?.code).toBe(-32601);
  });
});
