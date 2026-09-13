import { expect, test } from "bun:test";
import { connectAcpWork, selectPermissionOption } from "../src/acp-work.ts";
import { fakeAcpPeer } from "./fake-acp-peer.ts";

test("selectPermissionOption prefers the first allow_once or allow_always", () => {
  expect(
    selectPermissionOption([
      { optionId: "reject-once", kind: "reject_once" },
      { optionId: "allow-once", kind: "allow_once" },
    ])?.optionId,
  ).toBe("allow-once");
});

test("selectPermissionOption falls back to reject", () => {
  expect(
    selectPermissionOption([
      { optionId: "reject-always", kind: "reject_always" },
    ])?.optionId,
  ).toBe("reject-always");
});

test("connectAcpWork initializes and session/new", async () => {
  const peer = fakeAcpPeer();
  const client = await connectAcpWork(peer.clientIo);
  expect(peer.methods).toEqual(["initialize", "session/new"]);
  expect(client.sessionId).toBe("ses_test");
  client.close();
});

test("prompt forwards session/update and sets streamedUpdates", async () => {
  const peer = fakeAcpPeer({
    onPrompt: (send) => {
      send({
        jsonrpc: "2.0",
        method: "session/update",
        params: {
          sessionId: "ses_test",
          update: {
            sessionUpdate: "agent_thought_chunk",
            content: { type: "text", text: "hmm" },
          },
        },
      });
      send({
        jsonrpc: "2.0",
        method: "session/update",
        params: {
          sessionId: "ses_test",
          update: {
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: "hi" },
          },
        },
      });
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  const seen: unknown[] = [];
  const result = await client.prompt("hello", { onUpdate: (u) => seen.push(u) });
  expect(result.stopReason).toBe("end_turn");
  expect(result.code).toBe(0);
  expect(result.streamedUpdates).toBe(true);
  expect(result.output).toBe("hi");
  expect(seen[0]).toEqual({
    sessionUpdate: "agent_thought_chunk",
    content: { type: "text", text: "hmm" },
  });
  client.close();
});

test("session/request_permission selects allow_once", async () => {
  const peer = fakeAcpPeer({
    onPrompt: (_send, respond) => {
      respond({
        jsonrpc: "2.0",
        id: 99,
        method: "session/request_permission",
        params: {
          sessionId: "ses_test",
          toolCall: { toolCallId: "call_1" },
          options: [
            { optionId: "reject-once", kind: "reject_once" },
            { optionId: "allow-once", kind: "allow_once" },
          ],
        },
      });
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  await client.prompt("go");
  expect(peer.permissionOutcome).toEqual({
    outcome: { outcome: "selected", optionId: "allow-once" },
  });
  client.close();
});

test("unknown agent method is method-not-found", async () => {
  const peer = fakeAcpPeer({
    onPrompt: (_send, respond) => {
      respond({ jsonrpc: "2.0", id: 7, method: "fs/read_text_file", params: {} });
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  await client.prompt("go");
  expect(peer.errors[0]).toMatchObject({ id: 7, error: { code: -32601 } });
  client.close();
});

test("non-end-turn prompt result returns an error", async () => {
  const peer = fakeAcpPeer({ promptResult: { stopReason: "cancelled" } });
  const client = await connectAcpWork(peer.clientIo);
  const result = await client.prompt("cancel");
  expect(result).toMatchObject({ code: 1, stopReason: "error", streamedUpdates: true });
  client.close();
});

test("prompt JSON-RPC error returns an error", async () => {
  const peer = fakeAcpPeer({
    promptResult: {
      error: { code: -32000, message: "agent failed" },
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  const result = await client.prompt("fail");
  expect(result).toMatchObject({
    code: 1,
    stopReason: "error",
    output: "agent failed",
  });
  client.close();
});

test("missing prompt result returns an error", async () => {
  const peer = fakeAcpPeer({ promptResult: {} });
  const client = await connectAcpWork(peer.clientIo);
  const result = await client.prompt("missing");
  expect(result).toMatchObject({ code: 1, stopReason: "error" });
  client.close();
});

test("timeout cancels only unanswered permission requests", async () => {
  const peer = fakeAcpPeer({
    hangPrompt: true,
    onPrompt: (send) => {
      send({
        jsonrpc: "2.0",
        id: 42,
        method: "session/request_permission",
        params: {
          sessionId: "ses_test",
          options: [{ optionId: "allow-once", kind: "allow_once" }],
        },
      });
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  const result = await client.prompt("slow", { timeoutMs: 30 });
  expect(result.stopReason).toBe("error");
  expect(peer.permissionResults).toHaveLength(1);
  expect(peer.permissionResults[0]).toMatchObject({
    id: 42,
    result: { outcome: { outcome: "selected", optionId: "allow-once" } },
  });
  expect(peer.methods).toContain("session/cancel");
  client.close();
});

test("timeout sends session/cancel and returns error", async () => {
  const peer = fakeAcpPeer({ hangPrompt: true });
  const client = await connectAcpWork(peer.clientIo);
  const result = await client.prompt("slow", { timeoutMs: 30 });
  expect(result.stopReason).toBe("error");
  expect(peer.methods).toContain("session/cancel");
  client.close();
});

test("handshake timeout closes stdin", async () => {
  const peer = fakeAcpPeer({ hangInitialize: true });
  await expect(
    connectAcpWork(peer.clientIo, { handshakeTimeoutMs: 10 }),
  ).rejects.toThrow("ACP request timeout");
  expect(peer.ended).toBe(true);
});
