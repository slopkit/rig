// Run cost limit: what one submission's model calls cost, in USD.
//
// Every completed model call emits a `turn` event whose `response.usage.cost`
// carries the price Flue computed for it. This module sums those per
// submission, reports each new total, and says once when the total reaches
// `FLUE_RUN_COST_LIMIT_USD`. The runtime persists the totals it is sent and
// hands the last one back as `spentUsd` when it replays the turn, so a run
// that outlives this process keeps counting from what it had spent.
//
// No @flue imports on purpose: the unit test runs against the checkout with
// plain `node --test`.

/** How long the agent's `onRunCostLimit` hook may run. */
export const LIMIT_HOOK_TIMEOUT_MS = 15_000;

/**
 * `FLUE_RUN_COST_LIMIT_USD`: undefined when unset or empty (no limit), else a
 * positive finite number. Anything else throws, so the service fails at start
 * instead of running without the limit it was given.
 */
export function parseCostLimit(raw) {
  if (raw === undefined || raw.trim() === "") return undefined;
  const value = Number(raw.trim());
  if (!Number.isFinite(value) || value <= 0) {
    throw new Error(
      `FLUE_RUN_COST_LIMIT_USD must be a positive number of USD, got ${JSON.stringify(raw)}`,
    );
  }
  return value;
}

/** A work body's `spentUsd`: a finite amount >= 0, else 0. */
export function spentUsdFrom(value) {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : 0;
}

/**
 * What one observed event cost, or undefined when it is not a priced model
 * call. Unlike the context meter (usage.mjs), every call the submission paid
 * for counts: compaction, delegated task turns and failed calls included.
 */
export function turnCostUsd(event) {
  if (!event || event.type !== "turn") return undefined;
  const total = event.response?.usage?.cost?.total;
  return typeof total === "number" && Number.isFinite(total) && total > 0
    ? total
    : undefined;
}

/** `$1.02`; amounts under a cent keep two significant digits. */
export function formatUsd(value) {
  return value > 0 && value < 0.01
    ? `$${value.toPrecision(2)}`
    : `$${value.toFixed(2)}`;
}

/** The output of a run the limit stopped. */
export function limitMessage(spentUsd, limitUsd) {
  return `run cost limit reached: ${formatUsd(spentUsd)} spent of ${formatUsd(limitUsd)}`;
}

/**
 * Per-submission cost totals fed by `observe()`.
 *
 * `handler` goes to `observe()`. `attach(submissionId, { seedUsd, onTotal,
 * onLimit })` reports that submission's totals until the returned function is
 * called: once at attach (when above 0) and after every priced call.
 * `onLimit(spentUsd, limitUsd)` runs once per submission, the first time an
 * attached submission's total is at or over `limitUsd`, also when the seed
 * alone already is.
 *
 * Turns are counted whether or not anyone is attached, so a call that
 * finishes between `dispatch()` and `attach()` is not lost. The first attach
 * of a submission in this process adds its seed (what an earlier process
 * spent, which this one never saw); a later attach in the same process only
 * raises the total to its seed, because this process already counted what
 * that seed covers. Idle submissions are bounded by `maxIdle`, oldest first.
 */
export function createCostMeter({ limitUsd, maxIdle = 64 } = {}) {
  const entries = new Map();
  const attached = new Map();

  function entry(submissionId) {
    let found = entries.get(submissionId);
    if (found) {
      entries.delete(submissionId);
    } else {
      found = { total: 0, seeded: false, limitFired: false };
    }
    entries.set(submissionId, found);
    evict();
    return found;
  }

  function evict() {
    for (const id of entries.keys()) {
      if (entries.size - attached.size <= maxIdle) return;
      if (!attached.has(id)) entries.delete(id);
    }
  }

  function report(submissionId, found) {
    const watch = attached.get(submissionId);
    if (!watch) return;
    watch.onTotal?.(found.total);
    if (
      limitUsd !== undefined &&
      !found.limitFired &&
      found.total >= limitUsd
    ) {
      found.limitFired = true;
      watch.onLimit?.(found.total, limitUsd);
    }
  }

  function handler(event) {
    const submissionId = event?.submissionId;
    if (typeof submissionId !== "string" || !submissionId) return;
    const cost = turnCostUsd(event);
    if (cost === undefined) return;
    const found = entry(submissionId);
    found.total += cost;
    report(submissionId, found);
  }

  function attach(submissionId, { seedUsd = 0, onTotal, onLimit } = {}) {
    if (typeof submissionId !== "string" || !submissionId) return () => {};
    const watch = { onTotal, onLimit };
    attached.set(submissionId, watch);
    const found = entry(submissionId);
    const seed = spentUsdFrom(seedUsd);
    if (!found.seeded) {
      found.seeded = true;
      found.total += seed;
    } else if (seed > found.total) {
      found.total = seed;
    }
    if (found.total > 0) report(submissionId, found);
    return () => {
      if (attached.get(submissionId) === watch) attached.delete(submissionId);
      evict();
    };
  }

  return {
    handler,
    attach,
    total: (submissionId) => entries.get(submissionId)?.total ?? 0,
    limitReached: (submissionId) =>
      entries.get(submissionId)?.limitFired === true,
  };
}

/**
 * Run the agent module's `onRunCostLimit(details)`. It never throws and never
 * takes longer than `timeoutMs`: a failing or hanging hook is logged, and the
 * run stays stopped either way.
 */
export async function runLimitHook(
  hook,
  details,
  { timeoutMs = LIMIT_HOOK_TIMEOUT_MS, log = () => {} } = {},
) {
  if (typeof hook !== "function") return;
  let timer;
  const timeout = new Promise((resolve) => {
    timer = setTimeout(() => resolve("timeout"), timeoutMs);
  });
  try {
    const outcome = await Promise.race([
      Promise.resolve()
        .then(() => hook(details))
        .then(() => "done"),
      timeout,
    ]);
    if (outcome === "timeout") {
      log(`onRunCostLimit did not finish within ${timeoutMs}ms`);
    }
  } catch (error) {
    log(`onRunCostLimit failed: ${error?.message ?? String(error)}`);
  } finally {
    clearTimeout(timer);
  }
}
