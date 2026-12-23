/**
 * Keep only the chunks of one submission's response.
 *
 * Flue's `agent.read()` observes the conversation stream from its origin
 * (offset `-1`), so `onEvent` gets every chunk the conversation ever produced,
 * then the new ones. Forwarding them all made every turn open with the earlier
 * turns' text and tool calls, under their old ids, and rig recorded them again.
 *
 * A response is announced by a `message-started` chunk that names its
 * `submissionId`; its deltas, tool inputs and completion carry that chunk's
 * `messageId` (Flue rewrites every step of a response onto one id). Tool
 * outputs carry only the `toolCallId`, so they pass when their `tool-input`
 * did. Anything else (other submissions, `conversation-reset` snapshots,
 * settlements) is dropped; none of it maps onto an ACP update.
 *
 * A submission that joined another's busy response has no `message-started`
 * of its own, so it streams nothing; its reply text still comes from `read()`.
 */
export function createSubmissionChunkFilter(submissionId) {
  const messageIds = new Set();
  const toolCallIds = new Set();
  return (chunk) => {
    if (!chunk || typeof chunk !== "object") return false;
    switch (chunk.type) {
      case "message-started":
        if (chunk.submissionId !== submissionId) return false;
        messageIds.add(chunk.messageId);
        return true;
      case "message-delta":
      case "message-completed":
        return messageIds.has(chunk.messageId);
      case "tool-input":
        if (!messageIds.has(chunk.messageId)) return false;
        toolCallIds.add(chunk.toolCallId);
        return true;
      case "tool-output":
      case "tool-output-error":
        return toolCallIds.has(chunk.toolCallId);
      default:
        return false;
    }
  };
}
