import type { ToolUIPart } from "ai";

export type ToolState = ToolUIPart["state"];

export type SessionTool = {
  id?: string;
  name: string;
  state: ToolState;
  input?: unknown;
  output?: unknown;
  errorText?: string;
};

export type LogFrame = {
  stream: "session" | "process";
  text: string;
  kind?: "user" | "assistant" | "thought" | "tool" | "other";
  tool?: SessionTool;
};

export type Item = {
  key: string;
  kind: NonNullable<LogFrame["kind"]>;
  text: string;
  tool?: SessionTool;
};

export type UserPrompt = {
  id: string;
  preview: string;
};

const PROMPT_PREVIEW = 80;

function promptPreview(text: string): string {
  const body = text.startsWith("› ") ? text.slice(2) : text;
  const preview = body.replace(/\s+/g, " ").trim();
  if (preview.length <= PROMPT_PREVIEW) return preview;
  return `${preview.slice(0, 77)}…`;
}

export function userPromptNav(items: Item[]): UserPrompt[] {
  return items
    .filter((item) => item.kind === "user")
    .map((item, index) => ({
      id: `prompt-${index}`,
      preview: promptPreview(item.text) || `Prompt ${index + 1}`,
    }));
}

function patchTool(prev: SessionTool | undefined, next: SessionTool): SessionTool {
  const name =
    next.name && next.name !== "tool" ? next.name : (prev?.name ?? next.name);
  return {
    ...prev,
    ...next,
    name,
    input: next.input ?? prev?.input,
    output: next.output ?? prev?.output,
    errorText: next.errorText ?? prev?.errorText,
  };
}

/** Collapse tool_call + tool_call_update onto one Elements Tool card. */
export function mergeFrames(frames: LogFrame[]): Item[] {
  const items: Item[] = [];
  const toolIndex = new Map<string, number>();
  let n = 0;
  for (const frame of frames) {
    if (frame.stream !== "session") continue;
    const kind = frame.kind ?? "other";
    if (kind === "thought" || kind === "assistant" || kind === "user") {
      const last = items[items.length - 1];
      if (last?.kind === kind) {
        last.text += frame.text;
        continue;
      }
    }
    if (kind === "tool" && frame.tool?.id) {
      const existing = toolIndex.get(frame.tool.id);
      if (existing !== undefined) {
        const prev = items[existing];
        items[existing] = {
          ...prev,
          tool: patchTool(prev.tool, frame.tool),
          text: frame.text,
        };
        continue;
      }
      toolIndex.set(frame.tool.id, items.length);
    }
    items.push({
      key: `${n++}-${kind}-${frame.tool?.id ?? ""}`,
      kind,
      text: frame.text,
      ...(frame.tool ? { tool: frame.tool } : {}),
    });
  }
  return items;
}
