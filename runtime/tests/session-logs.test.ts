import { describe, expect, test } from "bun:test";
import {
  createSessionLogStore,
  type LogFrame,
} from "../src/session-logs.ts";

describe("session log store", () => {
  test("append and backlog keep session and process streams separate", () => {
    const logs = createSessionLogStore({ maxBytes: 10_000 });
    logs.append("s1", { stream: "session", text: "prompt" });
    logs.append("s1", {
      stream: "process",
      channel: "stdout",
      text: "boot\n",
    });
    logs.append("s1", {
      stream: "process",
      channel: "stderr",
      text: "warn\n",
    });

    expect(logs.backlog("s1", "session").map((f) => f.text)).toEqual([
      "prompt",
    ]);
    expect(logs.backlog("s1", "process").map((f) => f.text)).toEqual([
      "boot\n",
      "warn\n",
    ]);
    expect(logs.backlog("s1").map((f) => f.stream)).toEqual([
      "session",
      "process",
      "process",
    ]);
  });

  test("subscribe receives live frames after backlog", () => {
    const logs = createSessionLogStore();
    logs.append("s1", { stream: "session", text: "old" });
    const seen: LogFrame[] = [];
    const unsub = logs.subscribe("s1", (frame) => {
      seen.push(frame);
    });
    logs.append("s1", { stream: "process", channel: "stdout", text: "live" });
    unsub();
    logs.append("s1", { stream: "session", text: "after" });
    expect(seen.map((f) => f.text)).toEqual(["live"]);
  });

  test("ring buffer drops oldest frames when over maxBytes", () => {
    const logs = createSessionLogStore({ maxBytes: 40 });
    logs.append("s1", { stream: "session", text: "aaaaaaaaaa" }); // 10
    logs.append("s1", { stream: "session", text: "bbbbbbbbbb" }); // 10
    logs.append("s1", { stream: "session", text: "cccccccccc" }); // 10
    logs.append("s1", { stream: "session", text: "dddddddddd" }); // 10 (=40)
    logs.append("s1", { stream: "session", text: "eeeeeeeeee" }); // overflow
    const texts = logs.backlog("s1").map((f) => f.text);
    expect(texts[0]).not.toBe("aaaaaaaaaa");
    expect(texts.at(-1)).toBe("eeeeeeeeee");
    expect(Buffer.byteLength(texts.join(""), "utf8")).toBeLessThanOrEqual(40);
  });

  test("clear removes backlog for a session", () => {
    const logs = createSessionLogStore();
    logs.append("s1", { stream: "session", text: "x" });
    logs.clear("s1");
    expect(logs.backlog("s1")).toEqual([]);
  });

  test("process frames default to the supervisor category", () => {
    const logs = createSessionLogStore();
    const frame = logs.append("s1", {
      stream: "process",
      channel: "stdout",
      text: "session booting\n",
    });
    expect(frame.category).toBe("supervisor");
    expect(logs.backlog("s1", "process")[0]!.category).toBe("supervisor");
  });

  test("explicit categories survive and ACP frames carry none", () => {
    const logs = createSessionLogStore();
    logs.append("s1", {
      stream: "process",
      channel: "stdout",
      category: "trigger",
      text: "handler says hi\n",
    });
    logs.append("s1", { stream: "session", text: "user prompt" });
    const [process, session] = logs.backlog("s1") as [LogFrame, LogFrame];
    expect(process.category).toBe("trigger");
    expect(session.category).toBeUndefined();
  });
});
