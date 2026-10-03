import { describe, expect, test } from "bun:test";
import { onAcpMessage, onAcpOpen, type AcpWs } from "../src/handlers/acp-ws.ts";
import { authorizeSessionUpgrade } from "../src/handlers/session-upgrade-auth.ts";
import { createAcpBridge, type RunHarnessFn } from "../src/acp.ts";
import { SessionStore } from "../src/sessions.ts";
import { tokenCookieHeader } from "../src/web/token-cookie.ts";
import { createTestNixBackend } from "./test-backends.ts";

const stubHarness: RunHarnessFn = async (_session, work) => ({
  code: 0,
  stopReason: "end_turn",
  output: `ran: ${work?.prompt ?? ""}`,
});

function socket(id = "alpha") {
  const sent: string[] = [];
  const closed: number[] = [];
  const ws: AcpWs = {
    send: (data) => {
      sent.push(typeof data === "string" ? data : String(data));
    },
    close: (code) => {
      closed.push(code ?? 0);
    },
    data: { params: { id } },
  };
  return { ws, sent, closed };
}

describe("ACP websocket handler", () => {
  test("authorizeSessionUpgrade accepts a valid cookie token", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const set = { status: 200 };
    const result = authorizeSessionUpgrade(
      new Request("http://runtime.test/v1/sessions/alpha/acp/ws", {
        headers: { cookie: tokenCookieHeader("secret") },
      }),
      "alpha",
      "secret",
      store,
      set,
    );
    expect(result).toBeUndefined();
    expect(set.status).toBe(200);
  });

  test("authorizeSessionUpgrade rejects a missing token", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const set = { status: 200 };
    const result = authorizeSessionUpgrade(
      new Request("http://runtime.test/v1/sessions/alpha/acp/ws"),
      "alpha",
      "secret",
      store,
      set,
    );
    expect(result).toEqual({ error: "unauthorized" });
    expect(set.status).toBe(401);
  });

  test("onAcpOpen streams session/update notifications and unsubscribes", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const session = await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    const unsub = onAcpOpen(ws, { store, acp: bridge });
    bridge.pushUpdate(session.id, {
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "hi" },
    });
    unsub();
    expect(sent).toHaveLength(1);
    expect(JSON.parse(sent[0]!)).toMatchObject({
      method: "session/update",
      params: {
        sessionId: session.id,
        update: { sessionUpdate: "agent_message_chunk" },
      },
    });
  });

  test("onAcpMessage runs session/prompt and replies with the result", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const created = await store.create({ name: "alpha", agent: "deepwriter" });
    await store.whenReady(created.id);
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    await onAcpMessage(
      ws,
      { store, acp: bridge, runHarness: stubHarness },
      JSON.stringify({ jsonrpc: "2.0", id: 1, method: "session/prompt", params: { prompt: "go" } }),
    );
    const response = sent.map((s) => JSON.parse(s)).find((m) => m.id === 1);
    expect(response).toBeDefined();
    expect(response.result.stopReason).toBe("end_turn");
  });

  test("onAcpMessage returns method-not-found for an unknown method", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    await onAcpMessage(
      ws,
      { store, acp: bridge, runHarness: stubHarness },
      JSON.stringify({ jsonrpc: "2.0", id: 9, method: "nope", params: {} }),
    );
    const response = sent.map((s) => JSON.parse(s)).find((m) => m.id === 9);
    expect(response.error.code).toBe(-32601);
  });

  test("onAcpMessage returns a parse error for malformed JSON", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    await onAcpMessage(ws, { store, acp: bridge }, "not json");
    expect(JSON.parse(sent[0]!)).toMatchObject({ error: { code: -32700 } });
  });

  test("onAcpOpen replays the transcript when replay is set", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const session = await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    bridge.pushUpdate(session.id, {
      sessionUpdate: "user_message_chunk",
      content: { type: "text", text: "first" },
    });
    bridge.pushUpdate(session.id, {
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "second" },
    });
    const { ws, sent } = socket();
    const unsub = onAcpOpen(ws, { store, acp: bridge }, { replay: true });
    expect(sent.map((s) => JSON.parse(s).params.update.sessionUpdate)).toEqual([
      "user_message_chunk",
      "agent_message_chunk",
    ]);
    unsub();
  });

  test("onAcpOpen does not replay without the flag", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const session = await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    bridge.pushUpdate(session.id, { sessionUpdate: "agent_message_chunk" });
    const { ws, sent } = socket();
    const unsub = onAcpOpen(ws, { store, acp: bridge });
    expect(sent).toHaveLength(0);
    unsub();
  });
});
