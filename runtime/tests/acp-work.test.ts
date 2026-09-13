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

test("timeout sends session/cancel and returns error", async () => {
  const peer = fakeAcpPeer({ hangPrompt: true });
  const client = await connectAcpWork(peer.clientIo);
  const result = await client.prompt("slow", { timeoutMs: 30 });
  expect(result.stopReason).toBe("error");
  expect(peer.methods).toContain("session/cancel");
  client.close();
});
