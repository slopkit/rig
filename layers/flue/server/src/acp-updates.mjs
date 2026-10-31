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
    const name =
      typeof chunk.toolName === "string" && chunk.toolName.trim()
        ? chunk.toolName.trim()
        : "tool";
    const kind = kindOf(name);
    return {
      sessionUpdate: "tool_call",
      toolCallId: chunk.toolCallId,
      name,
      ...(kind ? { kind } : {}),
      title: titleOf(name, chunk.input) ?? name,
      status: "in_progress",
      ...(chunk.input !== undefined ? { rawInput: chunk.input } : {}),
    };
  }
  if (type === "tool-output") {
    if (typeof chunk.toolCallId !== "string" || !chunk.toolCallId) return null;
    const exitCode = exitCodeOf(chunk.output);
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
      ...(exitCode !== undefined ? { rawOutput: { exitCode } } : {}),
    };
  }
  if (type === "tool-output-error") {
    if (typeof chunk.toolCallId !== "string" || !chunk.toolCallId) return null;
    const text =
      typeof chunk.errorText === "string" && chunk.errorText
        ? chunk.errorText
        : "failed";
    return {
      sessionUpdate: "tool_call_update",
      toolCallId: chunk.toolCallId,
      status: "failed",
      content: [{ type: "content", content: { type: "text", text } }],
      error: text,
    };
  }
  return null;
}

const ALIASES = new Map([
  ["bash", "bash"],
  ["shell", "bash"],
  ["terminal", "bash"],
  ["run", "bash"],
  ["execute", "bash"],
  ["exec", "bash"],
  ["read", "read"],
  ["read_file", "read"],
  ["view", "read"],
  ["cat", "read"],
  ["edit", "edit"],
  ["write", "edit"],
  ["patch", "edit"],
  ["multiedit", "edit"],
  ["grep", "grep"],
  ["search", "grep"],
  ["glob", "glob"],
  ["list", "glob"],
  ["ls", "glob"],
]);

function canonical(name) {
  return ALIASES.get(name.trim().toLowerCase()) ?? name.trim();
}

/** The ACP kind for a tool name, so clients can group it without guessing. */
function kindOf(name) {
  switch (canonical(name)) {
    case "read":
      return "read";
    case "edit":
      return "edit";
    case "bash":
      return "execute";
    case "grep":
    case "glob":
      return "search";
    default:
      return undefined;
  }
}

function inputText(input, keys) {
  if (!input || typeof input !== "object") return undefined;
  for (const key of keys) {
    const value = input[key];
    if (typeof value === "string" && value.trim()) return value;
  }
  return undefined;
}

/**
 * A human target for the row: the command, path, or pattern the tool acts on.
 *
 * Flue reports only the tool name on `tool-input`, so without this the row
 * reads `bash` twice once the client also renders the title.
 */
function titleOf(name, input) {
  switch (canonical(name)) {
    case "bash":
      return inputText(input, ["command", "cmd", "script"]);
    case "read":
    case "edit":
      return inputText(input, ["file_path", "filePath", "path", "file", "filename"]);
    case "grep":
    case "glob":
      return inputText(input, ["pattern", "query"]);
    default:
      return undefined;
  }
}

/**
 * Flue's shell tool reports a non-zero exit as a normal result, so the code is
 * forwarded as `rawOutput` for clients that mark failed commands themselves.
 */
function exitCodeOf(output) {
  if (!output || typeof output !== "object") return undefined;
  const code = output.details?.exitCode ?? output.exitCode;
  return typeof code === "number" && Number.isFinite(code) ? code : undefined;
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
