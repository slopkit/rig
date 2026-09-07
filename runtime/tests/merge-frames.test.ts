import { describe, expect, test } from "bun:test";
import { mergeFrames } from "../web-transcript/src/merge-frames.ts";

describe("mergeFrames", () => {
  test("patches a tool_call_update onto the original Tool card", () => {
    const items = mergeFrames([
      {
        stream: "session",
        kind: "tool",
        text: "[Read file] input-available",
        tool: {
          id: "c1",
          name: "Read file",
          state: "input-available",
          input: { path: "/tmp/x" },
        },
      },
      {
        stream: "session",
        kind: "tool",
        text: "[tool] output-available",
        tool: {
          id: "c1",
          name: "tool",
          state: "output-available",
          output: "hello from disk",
        },
      },
    ]);
    expect(items).toHaveLength(1);
    expect(items[0]?.tool).toEqual({
      id: "c1",
      name: "Read file",
      state: "output-available",
      input: { path: "/tmp/x" },
      output: "hello from disk",
    });
  });

  test("concatenates consecutive thought chunks into one Reasoning trace", () => {
    const items = mergeFrames([
      {
        stream: "session",
        kind: "thought",
        text: "First I ",
      },
      {
        stream: "session",
        kind: "thought",
        text: "read the path.",
      },
      {
        stream: "session",
        kind: "assistant",
        text: "Done.",
      },
    ]);
    expect(items).toHaveLength(2);
    expect(items[0]).toMatchObject({
      kind: "thought",
      text: "First I read the path.",
    });
    expect(items[1]?.kind).toBe("assistant");
  });

  test("concatenates consecutive assistant chunks into one Message", () => {
    const items = mergeFrames([
      { stream: "session", kind: "assistant", text: "Round " },
      { stream: "session", kind: "assistant", text: "1" },
      { stream: "session", kind: "assistant", text: " complete." },
      {
        stream: "session",
        kind: "tool",
        text: "[comment] output-available",
        tool: { id: "c1", name: "comment", state: "output-available" },
      },
      { stream: "session", kind: "assistant", text: "Stopped here." },
    ]);
    expect(items.map((item) => ({ kind: item.kind, text: item.text }))).toEqual([
      { kind: "assistant", text: "Round 1 complete." },
      { kind: "tool", text: "[comment] output-available" },
      { kind: "assistant", text: "Stopped here." },
    ]);
  });
});
