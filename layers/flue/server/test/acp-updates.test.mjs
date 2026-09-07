import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const serverRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const srcDir = process.env.FLUE_AGENT_SERVER_SRC ?? join(serverRoot, "src");
const { acpUpdatesFromChunks } = await import(
  pathToFileURL(join(srcDir, "acp-updates.mjs")).href
);

test("maps Flue conversation chunks onto ACP session updates", () => {
  const updates = acpUpdatesFromChunks([
    {
      type: "message-delta",
      conversationId: "c1",
      messageId: "m1",
      kind: "reasoning",
      delta: "check the spec",
      position: { batch: 1, index: 0 },
    },
    {
      type: "tool-input",
      conversationId: "c1",
      messageId: "m1",
      toolCallId: "call_1",
      toolName: "spec_split_to_plans",
      input: { slug: "demo" },
      position: { batch: 1, index: 1 },
    },
    {
      type: "tool-output",
      conversationId: "c1",
      toolCallId: "call_1",
      output: { plans: ["task-a"] },
      position: { batch: 1, index: 2 },
    },
    {
      type: "tool-output-error",
      conversationId: "c1",
      toolCallId: "call_2",
      errorText: "wiki missing",
      position: { batch: 1, index: 3 },
    },
    {
      type: "message-delta",
      conversationId: "c1",
      messageId: "m1",
      kind: "text",
      delta: "opened !2",
      position: { batch: 1, index: 4 },
    },
    {
      type: "message-completed",
      conversationId: "c1",
      messageId: "m1",
      position: { batch: 1, index: 5 },
    },
  ]);

  assert.deepEqual(updates, [
    {
      sessionUpdate: "agent_thought_chunk",
      content: { type: "text", text: "check the spec" },
    },
    {
      sessionUpdate: "tool_call",
      toolCallId: "call_1",
      title: "spec_split_to_plans",
      status: "in_progress",
      rawInput: { slug: "demo" },
    },
    {
      sessionUpdate: "tool_call_update",
      toolCallId: "call_1",
      status: "completed",
      content: [
        {
          type: "content",
          content: { type: "text", text: '{"plans":["task-a"]}' },
        },
      ],
    },
    {
      sessionUpdate: "tool_call_update",
      toolCallId: "call_2",
      status: "failed",
      error: "wiki missing",
    },
    {
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "opened !2" },
    },
  ]);
});

test("skips empty deltas and unknown chunk types", () => {
  assert.deepEqual(
    acpUpdatesFromChunks([
      { type: "message-started", conversationId: "c1", messageId: "m1" },
      { type: "message-delta", kind: "text", delta: "" },
      { type: "conversation-reset", conversationId: "c1", snapshot: {} },
    ]),
    [],
  );
});
