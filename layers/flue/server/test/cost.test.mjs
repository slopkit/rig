// Unit tests for the run cost meter. No @flue imports, so these run against
// the checkout with plain `node --test`.
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  createCostMeter,
  formatUsd,
  limitMessage,
  parseCostLimit,
  runLimitHook,
  spentUsdFrom,
  turnCostUsd,
} from "../src/cost.mjs";

const turn = (total, fields = {}) => ({
  type: "turn",
  purpose: "agent",
  submissionId: "sub1",
  isError: false,
  response: { usage: { cost: { total } } },
  ...fields,
});

test("the limit is a positive number, or nothing when unset", () => {
  assert.equal(parseCostLimit(undefined), undefined);
  assert.equal(parseCostLimit(""), undefined);
  assert.equal(parseCostLimit("  "), undefined);
  assert.equal(parseCostLimit("1"), 1);
  assert.equal(parseCostLimit(" 0.25 "), 0.25);
  for (const raw of ["0", "-1", "abc", "Infinity", "NaN", "1usd"]) {
    assert.throws(() => parseCostLimit(raw), /FLUE_RUN_COST_LIMIT_USD/, raw);
  }
});

test("spentUsd is a finite amount of at least 0, else 0", () => {
  assert.equal(spentUsdFrom(0.5), 0.5);
  assert.equal(spentUsdFrom(0), 0);
  assert.equal(spentUsdFrom(-1), 0);
  assert.equal(spentUsdFrom("1"), 0);
  assert.equal(spentUsdFrom(Number.NaN), 0);
  assert.equal(spentUsdFrom(undefined), 0);
});

test("every priced turn counts, compaction, tasks and errors included", () => {
  assert.equal(turnCostUsd(turn(0.1)), 0.1);
  assert.equal(turnCostUsd(turn(0.1, { purpose: "compaction" })), 0.1);
  assert.equal(turnCostUsd(turn(0.1, { taskId: "t1" })), 0.1);
  assert.equal(turnCostUsd(turn(0.1, { parentSession: "p" })), 0.1);
  assert.equal(turnCostUsd(turn(0.1, { isError: true })), 0.1);
  assert.equal(turnCostUsd(turn(0)), undefined);
  assert.equal(turnCostUsd(turn(-1)), undefined);
  assert.equal(turnCostUsd(turn(Number.NaN)), undefined);
  assert.equal(turnCostUsd({ type: "turn", response: {} }), undefined);
  assert.equal(turnCostUsd({ ...turn(0.1), type: "tool" }), undefined);
  assert.equal(turnCostUsd(undefined), undefined);
});

test("totals are reported per submission, also before anyone attaches", () => {
  const meter = createCostMeter();
  meter.handler(turn(0.25));
  meter.handler(turn(0.5, { submissionId: "other" }));
  meter.handler(turn(0.5, { submissionId: undefined }));
  const totals = [];
  const detach = meter.attach("sub1", { onTotal: (t) => totals.push(t) });
  meter.handler(turn(0.25));
  meter.handler(turn(0.1, { submissionId: "other" }));
  detach();
  meter.handler(turn(0.25));
  assert.deepEqual(totals, [0.25, 0.5]);
  assert.equal(meter.total("sub1"), 0.75);
  assert.equal(meter.total("other"), 0.6);
  assert.equal(meter.total("never"), 0);
});

test("the first attach adds its seed; a later one only raises the total", () => {
  const meter = createCostMeter();
  // A fresh process: recovery ran a call before the replay attached.
  meter.handler(turn(0.25));
  meter.attach("sub1", { seedUsd: 1 })();
  assert.equal(meter.total("sub1"), 1.25);
  // Same process, replayed again with what the runtime last saved.
  meter.attach("sub1", { seedUsd: 1 })();
  assert.equal(meter.total("sub1"), 1.25);
  meter.attach("sub1", { seedUsd: 2 })();
  assert.equal(meter.total("sub1"), 2);
});

test("the limit fires once, at or over it", () => {
  const meter = createCostMeter({ limitUsd: 1 });
  const fired = [];
  const onLimit = (spent, limit) => fired.push([spent, limit]);
  meter.attach("sub1", { onLimit });
  meter.handler(turn(0.5));
  assert.equal(meter.limitReached("sub1"), false);
  meter.handler(turn(0.5));
  meter.handler(turn(0.5));
  assert.deepEqual(fired, [[1, 1]]);
  assert.equal(meter.limitReached("sub1"), true);
  // A second request for the same submission is not told again.
  meter.attach("sub1", { onLimit });
  assert.equal(fired.length, 1);
});

test("a submission over the limit before it is attached fires at attach", () => {
  const meter = createCostMeter({ limitUsd: 1 });
  meter.handler(turn(1.5));
  const fired = [];
  meter.attach("sub1", { onLimit: (spent) => fired.push(spent) });
  assert.deepEqual(fired, [1.5]);
});

test("a replay whose seed is already at the limit fires at attach", () => {
  const meter = createCostMeter({ limitUsd: 1 });
  const totals = [];
  const fired = [];
  meter.attach("sub1", {
    seedUsd: 1.02,
    onTotal: (t) => totals.push(t),
    onLimit: (spent, limit) => fired.push([spent, limit]),
  });
  assert.deepEqual(totals, [1.02]);
  assert.deepEqual(fired, [[1.02, 1]]);
});

test("no limit never fires", () => {
  const meter = createCostMeter();
  let fired = false;
  meter.attach("sub1", { seedUsd: 1000, onLimit: () => (fired = true) });
  meter.handler(turn(1000));
  assert.equal(fired, false);
});

test("idle submissions are bounded, attached ones are kept", () => {
  const meter = createCostMeter({ maxIdle: 2 });
  meter.attach("live", {});
  for (const id of ["a", "b", "c"]) {
    meter.handler(turn(0.1, { submissionId: id }));
  }
  meter.handler(turn(0.1, { submissionId: "live" }));
  assert.equal(meter.total("a"), 0);
  assert.equal(meter.total("b"), 0.1);
  assert.equal(meter.total("c"), 0.1);
  assert.equal(meter.total("live"), 0.1);
});

test("the limit message names both amounts", () => {
  assert.equal(
    limitMessage(1.0234, 1),
    "run cost limit reached: $1.02 spent of $1.00",
  );
  assert.equal(formatUsd(0.0042), "$0.0042");
  assert.equal(formatUsd(0), "$0.00");
});

test("the limit hook is awaited, bounded, and never throws", async () => {
  const seen = [];
  await runLimitHook((details) => seen.push(details), { spentUsd: 1 });
  assert.deepEqual(seen, [{ spentUsd: 1 }]);

  const logs = [];
  const log = (line) => logs.push(line);
  await runLimitHook(
    () => {
      throw new Error("boom");
    },
    {},
    { log },
  );
  await runLimitHook(() => Promise.reject(new Error("later")), {}, { log });
  const started = Date.now();
  await runLimitHook(() => new Promise(() => {}), {}, { timeoutMs: 50, log });
  assert.ok(Date.now() - started < 1000);
  await runLimitHook(undefined, {}, { log });
  assert.deepEqual(logs, [
    "onRunCostLimit failed: boom",
    "onRunCostLimit failed: later",
    "onRunCostLimit did not finish within 50ms",
  ]);
});
