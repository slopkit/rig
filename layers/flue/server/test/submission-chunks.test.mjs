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
