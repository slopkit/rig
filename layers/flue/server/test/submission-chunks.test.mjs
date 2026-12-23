import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const serverRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const srcDir = process.env.FLUE_AGENT_SERVER_SRC ?? join(serverRoot, "src");
const { createSubmissionChunkFilter } = await import(
  pathToFileURL(join(srcDir, "submission-chunks.mjs")).href
);
const { acpUpdatesFromChunks } = await import(
  pathToFileURL(join(srcDir, "acp-updates.mjs")).href
);

/** One response as Flue 2.0.3 projects it onto the conversation stream. */
function response(submissionId, messageId, toolCallId, text) {
  return [
    {
      type: "message-appended",
      conversationId: "c1",
      message: { id: `u-${submissionId}`, role: "user", submissionId, parts: [] },
    },
    { type: "message-started", conversationId: "c1", messageId, submissionId },
    {
      type: "message-delta",
      conversationId: "c1",
      messageId,
      kind: "reasoning",
      delta: `thinking about ${submissionId}`,
    },
    {
      type: "tool-input",
      conversationId: "c1",
      messageId,
      toolCallId,
      toolName: "bash",
      input: { command: "ls" },
    },
    { type: "tool-output", conversationId: "c1", toolCallId, output: "ok" },
    // A later step of the same response: Flue rewrites it onto `messageId`.
    { type: "message-started", conversationId: "c1", messageId, submissionId },
    { type: "message-delta", conversationId: "c1", messageId, kind: "text", delta: text },
    { type: "message-completed", conversationId: "c1", messageId },
    {
      type: "submission-settled",
      conversationId: "c1",
      submissionId,
      outcome: "completed",
    },
  ];
}

test("a later turn streams only its own submission, not the conversation's history", () => {
  const stream = [
    ...response("sub-1", "m-1", "call_00_first", "first answer"),
    {
      type: "conversation-reset",
      conversationId: "c1",
      snapshot: { messages: [], settlements: [] },
    },
    ...response("sub-2", "m-2", "call_00_second", "second answer"),
    ...response("sub-3", "m-3", "call_00_third", "third answer"),
  ];
  const own = createSubmissionChunkFilter("sub-3");
  const updates = acpUpdatesFromChunks(stream.filter(own));

  assert.deepEqual(
    updates.map((update) => update.toolCallId).filter(Boolean),
    ["call_00_third", "call_00_third"],
  );
  assert.deepEqual(
    updates
      .filter((update) => update.sessionUpdate !== "tool_call" && !update.toolCallId)
      .map((update) => update.content.text),
    ["thinking about sub-3", "third answer"],
  );
});

test("a tool output from another submission is dropped even under a known message", () => {
  const own = createSubmissionChunkFilter("sub-2");
  assert.equal(
    own({ type: "message-started", messageId: "m-2", submissionId: "sub-2" }),
    true,
  );
  assert.equal(
    own({ type: "tool-output-error", toolCallId: "call_other", errorText: "x" }),
    false,
  );
  assert.equal(own(null), false);
  assert.equal(own({ type: "message-delta", messageId: "m-1", delta: "old" }), false);
});

/** Stamp each chunk with the position Flue gives it: one batch per chunk. */
function positioned(chunks, firstBatch = 1) {
  return chunks.map((chunk, index) => ({
    ...chunk,
    position: { batch: firstBatch + index, index: 0 },
  }));
}

test("a re-delivered turn resumes after the last chunk the runtime recorded", () => {
  const stream = positioned([
    ...response("sub-1", "m-1", "call_00_first", "first answer"),
    ...response("sub-2", "m-2", "call_00_second", "second answer"),
  ]);
  const toolInput = stream.find((chunk) => chunk.toolCallId === "call_00_second");
  const own = createSubmissionChunkFilter("sub-2", { after: toolInput.position });
  const updates = acpUpdatesFromChunks(stream.filter(own));

  // The tool call and everything before it were recorded already; its output
  // still passes, because the call registered before the resume point.
  assert.deepEqual(
    updates.map((update) => update.sessionUpdate),
    ["tool_call_update", "agent_message_chunk"],
  );
  assert.equal(updates[0].toolCallId, "call_00_second");
  assert.equal(updates[1].content.text, "second answer");
});

test("a chunk a read delivers again is forwarded once", () => {
  const turn = positioned(response("sub-1", "m-1", "call_00_first", "answer"));
  const own = createSubmissionChunkFilter("sub-1");
  const updates = acpUpdatesFromChunks([...turn, ...turn].filter(own));
  assert.deepEqual(
    updates.map((update) => update.sessionUpdate),
    ["agent_thought_chunk", "tool_call", "tool_call_update", "agent_message_chunk"],
  );
});

test("an `after` that is not a position is ignored", () => {
  const turn = positioned(response("sub-1", "m-1", "call_00_first", "answer"));
  for (const after of [undefined, null, "3", { batch: "1", index: 0 }]) {
    const own = createSubmissionChunkFilter("sub-1", { after });
    assert.equal(acpUpdatesFromChunks(turn.filter(own)).length, 4);
  }
});
