// Unit tests for the Flue portable-hook event handler.
//
// The module has no @flue imports on purpose, so these run against the
// checkout with plain `node --test`.
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
  createHookHandler,
  encodeMeta,
  exitCodeOf,
  loadModel,
  normalizeArgs,
  spawnHook,
} from "../src/portable-hooks.mjs";

test("loadModel reads the composed default model from harness.json", () => {
  const home = mkdtempSync(join(tmpdir(), "flue-model-"));
  writeFileSync(join(home, "harness.json"), JSON.stringify({ model: "deepseek/deepseek-chat" }));
  assert.equal(loadModel(home), "deepseek/deepseek-chat");

  // No model key, or no file at all, leaves it unset.
  writeFileSync(join(home, "harness.json"), JSON.stringify({ mode: "service" }));
  assert.equal(loadModel(home), undefined);
  assert.equal(loadModel(join(home, "missing")), undefined);
});

test("normalizes string and object tool args", () => {
  assert.deepEqual(normalizeArgs("git push"), { command: "git push" });
  assert.deepEqual(normalizeArgs({ command: "git push", cwd: "/w" }), {
    command: "git push",
    cwd: "/w",
  });
  assert.deepEqual(normalizeArgs(7), {});
});

test("reads the shell exit code from a terminal tool event", () => {
  assert.equal(
    exitCodeOf({ result: { details: { exitCode: 1 } }, isError: false }),
    1,
  );
  assert.equal(exitCodeOf({ result: { exitCode: 0 }, isError: false }), 0);
  assert.equal(exitCodeOf({ isError: true }), 1);
  assert.equal(exitCodeOf({ isError: false }), 0);
});

test("tool.after runs with the tool name, args, and exit code", () => {
  const calls = [];
  const handle = createHookHandler({
    hooks: [{ hook: "tool.after", layer: "gitlab", command: "echo after" }],
    run: (command, meta) => calls.push({ command, meta }),
  });

  handle({
    type: "tool_start",
    toolName: "bash",
    toolCallId: "call-1",
    args: { command: "git push origin main" },
  });
  assert.equal(calls.length, 0, "tool_start must not run the after hook yet");

  handle({
    type: "tool",
    toolName: "bash",
    toolCallId: "call-1",
    isError: false,
    result: { details: { exitCode: 0 } },
  });

  assert.equal(calls.length, 1);
  assert.equal(calls[0].command, "echo after");
  assert.deepEqual(calls[0].meta, {
    hook: "tool.after",
    layer: "gitlab",
    input: { tool: "bash" },
    output: { args: { command: "git push origin main" }, exitCode: 0 },
  });
});

test("a non-zero exit is not success and still runs tool.after", () => {
  const calls = [];
  const handle = createHookHandler({
    hooks: [{ hook: "tool.after", layer: "gitlab", command: "refresh" }],
    run: (_command, meta) => calls.push(meta),
  });

  handle({
    type: "tool_start",
    toolName: "bash",
    toolCallId: "call-2",
    args: { command: "git push origin broken" },
  });
  handle({
    type: "tool",
    toolName: "bash",
    toolCallId: "call-2",
    isError: false,
    result: { details: { exitCode: 128 } },
  });

  assert.equal(calls.length, 1);
  assert.equal(calls[0].output.exitCode, 128);
});

test("session.start, prompt.submit, and session.idle map to hooks", () => {
  const fired = [];
  const handle = createHookHandler({
    hooks: [
      { hook: "session.start", layer: "base", command: "s-start" },
      { hook: "prompt.submit", layer: "base", command: "s-prompt" },
      { hook: "session.idle", layer: "base", command: "s-idle" },
      { hook: "tool.before", layer: "base", command: "never" },
    ],
    run: (command, meta) => fired.push({ command, meta }),
  });

  handle({ type: "agent_start", harness: "flue" });
  handle({ type: "agent_start", harness: "flue" }); // once per process
  handle({ type: "submission_queued", submissionId: "s1" });
  handle({ type: "submission_queued", submissionId: "s1" }); // replay dedup
  handle({ type: "submission_queued", submissionId: "s2" });
  handle({ type: "idle" });
  handle({ type: "log", level: "info", message: "ignored" });

  assert.deepEqual(
    fired.map((entry) => entry.command),
    ["s-start", "s-prompt", "s-prompt", "s-idle"],
  );
  const start = fired.find((entry) => entry.command === "s-start").meta;
  assert.equal(start.hook, "session.start");
  assert.equal(start.layer, "base");
  assert.equal(start.event.type, "agent_start");
  const prompt = fired.find((entry) => entry.command === "s-prompt").meta;
  assert.equal(prompt.hook, "prompt.submit");
  assert.equal(prompt.input.submissionId, "s1");
  assert.equal(prompt.event, undefined);
  const idle = fired.find((entry) => entry.command === "s-idle").meta;
  assert.equal(idle.event.type, "idle");
});

test("encodeMeta bounds an oversized payload before dropping detail", () => {
  const meta = {
    hook: "tool.after",
    layer: "base",
    input: { tool: "bash" },
    output: { args: { command: "x".repeat(200_000) } },
  };
  const encoded = encodeMeta(meta);
  assert.ok(Buffer.byteLength(encoded) <= 64 * 1024);
  const parsed = JSON.parse(encoded);
  assert.equal(parsed.hook, "tool.after");
  assert.equal(parsed.outputOmitted, true);
});

test("spawnHook runs the command with the hook metadata in the env", async () => {
  const dir = mkdtempSync(join(tmpdir(), "flue-hook-"));
  const captured = join(dir, "meta.json");
  spawnHook(`printf '%s' "$KIT_HOOK_META" > ${JSON.stringify(captured)}`, {
    hook: "tool.after",
    layer: "gitlab",
    input: { tool: "bash" },
    output: { args: { command: "git push origin main" }, exitCode: 0 },
  });
  for (let i = 0; i < 100 && !existsSync(captured); i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  const meta = JSON.parse(readFileSync(captured, "utf8"));
  assert.equal(meta.hook, "tool.after");
  assert.equal(meta.layer, "gitlab");
  assert.equal(meta.input.tool, "bash");
  assert.deepEqual(meta.output.args, { command: "git push origin main" });
  assert.equal(meta.output.exitCode, 0);
});
