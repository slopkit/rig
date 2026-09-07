/** Map an ACP session update onto a Session-tab part (text + optional tool). */

export type SessionPartKind = "user" | "assistant" | "thought" | "tool" | "other";

export type ToolState =
  | "input-streaming"
  | "input-available"
  | "approval-requested"
  | "approval-responded"
  | "output-available"
  | "output-error"
  | "output-denied";

export type SessionToolPart = {
  id?: string;
  name: string;
  state: ToolState;
  input?: unknown;
  output?: unknown;
  errorText?: string;
};

export type SessionPart = {
  kind: SessionPartKind;
  text: string;
  tool?: SessionToolPart;
};

type AcpRec = {
  sessionUpdate?: unknown;
  content?: { type?: unknown; text?: unknown };
  toolCallId?: unknown;
  title?: unknown;
  kind?: unknown;
  status?: unknown;
  rawInput?: unknown;
  input?: unknown;
  name?: unknown;
  toolName?: unknown;
};

function contentText(rec: AcpRec): string | undefined {
  return rec.content && typeof rec.content.text === "string"
    ? rec.content.text
    : undefined;
}

function toolOutput(update: Record<string, unknown>): unknown {
  const content = update.content;
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return update.output ?? update.result;
  const texts: string[] = [];
  for (const item of content) {
    if (!item || typeof item !== "object") continue;
    const rec = item as {
      type?: unknown;
      content?: { type?: unknown; text?: unknown };
      text?: unknown;
    };
    if (typeof rec.text === "string") texts.push(rec.text);
    if (rec.content && typeof rec.content.text === "string") {
      texts.push(rec.content.text);
    }
  }
  if (texts.length > 0) return texts.join("\n");
  return update.output ?? update.result;
}

function toolState(status: unknown): ToolState {
  switch (status) {
    case "pending":
      return "input-streaming";
    case "in_progress":
    case "in-progress":
      return "input-available";
    case "completed":
      return "output-available";
    case "failed":
    case "error":
      return "output-error";
    case "cancelled":
    case "canceled":
      return "output-denied";
    default:
      return "input-available";
  }
}

function toolName(rec: AcpRec): string {
  if (typeof rec.title === "string" && rec.title.trim()) return rec.title;
  if (typeof rec.name === "string" && rec.name.trim()) return rec.name;
  if (typeof rec.toolName === "string" && rec.toolName.trim()) return rec.toolName;
  if (typeof rec.kind === "string" && rec.kind.trim()) return rec.kind;
  return "tool";
}

function asRecord(update: unknown): Record<string, unknown> | null {
  return update && typeof update === "object"
    ? (update as Record<string, unknown>)
    : null;
}

export function sessionPartFromAcp(update: unknown): SessionPart {
  if (!update || typeof update !== "object") {
    return { kind: "other", text: String(update ?? "") };
  }
  const rec = update as AcpRec;
  const kind = typeof rec.sessionUpdate === "string" ? rec.sessionUpdate : "update";
  const text = contentText(rec);

  if (kind === "user_message_chunk") {
    return { kind: "user", text: `› ${text ?? ""}` };
  }
  if (kind === "agent_message_chunk") {
    return { kind: "assistant", text: text ?? JSON.stringify(update) };
  }
  if (kind === "agent_thought_chunk") {
    return { kind: "thought", text: text ?? JSON.stringify(update) };
  }
  if (kind === "tool_call" || kind === "tool_call_update") {
    const raw = asRecord(update) ?? {};
    const status = rec.status;
    const state = toolState(status);
    const name = toolName(rec);
    const id = typeof rec.toolCallId === "string" ? rec.toolCallId : undefined;
    const input = rec.rawInput ?? rec.input;
    const output = kind === "tool_call_update" || status === "completed"
      ? toolOutput(raw)
      : undefined;
    const tool: SessionToolPart = {
      ...(id ? { id } : {}),
      name,
      state,
      ...(input !== undefined ? { input } : {}),
      ...(output !== undefined ? { output } : {}),
      ...(state === "output-error"
        ? { errorText: typeof raw.error === "string" ? raw.error : "failed" }
        : {}),
    };
    return {
      kind: "tool",
      text: `[${name}] ${state}`,
      tool,
    };
  }
  return {
    kind: "other",
    text: `[${kind}] ${text ?? JSON.stringify(update)}`,
  };
}
