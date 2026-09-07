import { describe, expect, test } from "bun:test";
import { sessionPartFromAcp } from "../src/session-part.ts";

describe("sessionPartFromAcp", () => {
  test("maps user and agent text chunks", () => {
    expect(
      sessionPartFromAcp({
        sessionUpdate: "user_message_chunk",
        content: { type: "text", text: "hello" },
      }),
    ).toEqual({
      kind: "user",
      text: "› hello",
    });
    expect(
      sessionPartFromAcp({
        sessionUpdate: "agent_message_chunk",
        content: { type: "text", text: "hi" },
      }),
    ).toEqual({
      kind: "assistant",
      text: "hi",
    });
    expect(
      sessionPartFromAcp({
        sessionUpdate: "agent_thought_chunk",
        content: { type: "text", text: "consider the file" },
      }),
    ).toEqual({
      kind: "thought",
      text: "consider the file",
    });
  });

  test("maps ACP tool_call to an Elements tool part", () => {
    const part = sessionPartFromAcp({
      sessionUpdate: "tool_call",
      toolCallId: "call_1",
      title: "Read file",
      kind: "read",
      status: "in_progress",
      rawInput: { path: "/tmp/x" },
    });
    expect(part.kind).toBe("tool");
    expect(part.tool).toEqual({
      id: "call_1",
      name: "Read file",
      state: "input-available",
      input: { path: "/tmp/x" },
    });
    expect(part.text).toContain("Read file");
  });

  test("maps tool_call_update completed with text content", () => {
    const part = sessionPartFromAcp({
      sessionUpdate: "tool_call_update",
      toolCallId: "call_1",
      status: "completed",
      content: [
        { type: "content", content: { type: "text", text: "file body" } },
      ],
    });
    expect(part.kind).toBe("tool");
    expect(part.tool?.id).toBe("call_1");
    expect(part.tool?.state).toBe("output-available");
    expect(part.tool?.output).toBe("file body");
  });

  test("maps a failed tool_call", () => {
    const part = sessionPartFromAcp({
      sessionUpdate: "tool_call",
      toolCallId: "call_2",
      title: "bash",
      status: "failed",
      rawInput: { command: "nope" },
    });
    expect(part.tool?.state).toBe("output-error");
    expect(part.tool?.errorText).toBeTruthy();
  });
});
