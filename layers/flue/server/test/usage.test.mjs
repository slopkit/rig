// Unit tests for the context-window usage router. The model lookup is
// injected, so these run against the checkout with plain `node --test`.
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  contextUsed,
  contextWindowResolver,
  createUsageRouter,
  usageUpdateFromEvent,
} from "../src/usage.mjs";

const usage = (input, output, cacheRead = 0, cacheWrite = 0) => ({
  input,
  output,
  cacheRead,
  cacheWrite,
  totalTokens: input + output + cacheRead + cacheWrite,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
});

const turn = (fields = {}) => ({
  type: "turn",
  purpose: "agent",
  submissionId: "sub1",
  isError: false,
  request: { providerId: "anthropic", requestedModel: "claude-x" },
  response: { usage: usage(1000, 200, 40000, 500) },
  ...fields,
});

const window200k = () => 200000;

test("context used counts input, both caches and output", () => {
  assert.equal(contextUsed(usage(1000, 200, 40000, 500)), 41700);
  assert.equal(contextUsed({ input: 10, output: 5 }), 15);
  assert.equal(contextUsed(usage(0, 0)), undefined);
  assert.equal(contextUsed({ input: -1, output: 5 }), undefined);
  assert.equal(contextUsed({ input: Number.NaN }), undefined);
  assert.equal(contextUsed(undefined), undefined);
});

test("an agent turn becomes an ACP usage_update", () => {
  assert.deepEqual(usageUpdateFromEvent(turn(), window200k), {
    sessionUpdate: "usage_update",
    used: 41700,
    size: 200000,
  });
});

test("turns that are not the main conversation's context are skipped", () => {
  const skip = (fields) =>
    assert.equal(usageUpdateFromEvent(turn(fields), window200k), null);
  skip({ purpose: "compaction" });
  skip({ purpose: "compaction_prefix" });
  skip({ taskId: "t1" });
  skip({ parentSession: "s0" });
  skip({ isError: true });
  skip({ response: {} });
  skip({ type: "operation" });
  // An unknown window gives no reading rather than a meter with no scale.
  assert.equal(usageUpdateFromEvent(turn(), () => 0), null);
});

test("the resolver reads contextWindow and treats failures as unknown", () => {
  const calls = [];
  const resolve = contextWindowResolver((spec) => {
    calls.push(spec);
    if (spec === "anthropic/claude-x") return { contextWindow: 200000 };
    if (spec === "deepseek/deepseek-chat") return { contextWindow: 0 };
    throw new Error("unknown provider");
  });
  const req = (providerId, requestedModel) => ({ providerId, requestedModel });
  assert.equal(resolve(req("anthropic", "claude-x")), 200000);
  assert.equal(resolve(req("anthropic", "claude-x")), 200000);
  assert.equal(resolve(req("deepseek", "deepseek-chat")), 0);
  assert.equal(resolve(req("nope", "m")), 0);
  assert.equal(resolve(undefined), 0);
  // Lookups are cached per model.
  assert.deepEqual(calls, ["anthropic/claude-x", "deepseek/deepseek-chat", "nope/m"]);
});

test("the router delivers to the submission's listener only", () => {
  const router = createUsageRouter(window200k);
  const one = [];
  const two = [];
  const stopOne = router.listen("sub1", (update) => one.push(update));
  router.listen("sub2", (update) => two.push(update));
  router.handler(turn());
  router.handler(turn({ submissionId: "sub2", response: { usage: usage(10, 5) } }));
  assert.equal(one.length, 1);
  assert.equal(one[0].used, 41700);
  assert.deepEqual(two.map((u) => u.used), [15]);
  stopOne();
  router.handler(turn());
  assert.equal(one.length, 1);
});

test("a reading that arrives before listen() is replayed, newest only", () => {
  const router = createUsageRouter(window200k);
  router.handler(turn({ response: { usage: usage(10, 5) } }));
  router.handler(turn({ response: { usage: usage(20, 5) } }));
  const got = [];
  router.listen("sub1", (update) => got.push(update.used));
  assert.deepEqual(got, [25]);
});

test("unclaimed readings are bounded", () => {
  const router = createUsageRouter(window200k, { maxPending: 2 });
  for (const id of ["a", "b", "c"]) router.handler(turn({ submissionId: id }));
  const got = [];
  for (const id of ["a", "b", "c"]) router.listen(id, () => got.push(id));
  assert.deepEqual(got, ["b", "c"]);
});

test("events without a submission are ignored", () => {
  const router = createUsageRouter(window200k);
  router.handler(turn({ submissionId: undefined }));
  router.handler(null);
  const got = [];
  router.listen("sub1", (update) => got.push(update));
  assert.deepEqual(got, []);
});
