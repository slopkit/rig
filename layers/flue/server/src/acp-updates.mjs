/** Map Flue conversation-stream chunks onto ACP session updates. */

export function acpUpdatesFromChunks(chunks) {
  const updates = [];
  if (!Array.isArray(chunks)) return updates;
  for (const chunk of chunks) {
    const update = acpUpdateFromChunk(chunk);
    if (update) updates.push(update);
  }
  return updates;
}

export function acpUpdateFromChunk(chunk) {
  if (!chunk || typeof chunk !== "object") return null;
  const type = chunk.type;
  if (type === "message-delta") {
    const text = typeof chunk.delta === "string" ? chunk.delta : "";
    if (!text) return null;
    const sessionUpdate =
      chunk.kind === "reasoning" ? "agent_thought_chunk" : "agent_message_chunk";
    return {
      sessionUpdate,
      content: { type: "text", text },
    };
  }
  if (type === "tool-input") {
    if (typeof chunk.toolCallId !== "string" || !chunk.toolCallId) return null;
    const title =
      typeof chunk.toolName === "string" && chunk.toolName.trim()
        ? chunk.toolName
        : "tool";
    return {
      sessionUpdate: "tool_call",
      toolCallId: chunk.toolCallId,
      title,
      status: "in_progress",
      ...(chunk.input !== undefined ? { rawInput: chunk.input } : {}),
    };
  }
  if (type === "tool-output") {
    if (typeof chunk.toolCallId !== "string" || !chunk.toolCallId) return null;
    return {
      sessionUpdate: "tool_call_update",
      toolCallId: chunk.toolCallId,
      status: "completed",
      content: [
        {
          type: "content",
          content: { type: "text", text: toolText(chunk.output) },
        },
      ],
    };
  }
  if (type === "tool-output-error") {
    if (typeof chunk.toolCallId !== "string" || !chunk.toolCallId) return null;
    return {
      sessionUpdate: "tool_call_update",
      toolCallId: chunk.toolCallId,
      status: "failed",
      error:
        typeof chunk.errorText === "string" && chunk.errorText
          ? chunk.errorText
          : "failed",
    };
  }
  return null;
}

function toolText(output) {
  if (typeof output === "string") return output;
  if (output === undefined) return "";
  try {
    return JSON.stringify(output);
  } catch {
    return String(output);
  }
}
