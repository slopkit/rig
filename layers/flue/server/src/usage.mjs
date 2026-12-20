// Context-window usage for the chat's Context pane.
//
// Flue's dispatch/read API returns no token counts, but its runtime
// observation stream does: every completed model call emits a `turn` event
// with the provider-reported `response.usage`. This module turns those into
// ACP `usage_update` session updates (`{ used, size }`) for the submission that
// made the call.
//
// The module has no @flue imports on purpose: the model lookup is injected, so
// the unit test runs against the checkout with plain `node --test`.

/**
 * Tokens the conversation occupies after a model call: everything the call
 * read (fresh, cached, and newly cached input) plus what it wrote, which is
 * part of the next call's input.
 */
export function contextUsed(usage) {
  if (!usage || typeof usage !== "object") return undefined;
  let total = 0;
  for (const key of ["input", "cacheRead", "cacheWrite", "output"]) {
    const value = usage[key];
    if (value === undefined) continue;
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
      return undefined;
    }
    total += value;
  }
  return total > 0 ? total : undefined;
}

/**
 * The ACP `usage_update` for one observed runtime event, or null when the
 * event does not describe the main conversation's context.
 *
 * Only `agent` turns count: a compaction call summarizes the history in a
 * context of its own. Turns inside a delegated task session (`taskId` or
 * `parentSession`) run in the subagent's context, not this conversation's.
 * A model whose window is unknown (`0`, as for a layer provider that does not
 * declare one) yields nothing rather than a meter with no scale.
 */
export function usageUpdateFromEvent(event, contextWindowFor) {
  if (!event || event.type !== "turn") return null;
  if (event.purpose !== undefined && event.purpose !== "agent") return null;
  if (event.taskId || event.parentSession) return null;
  if (event.isError) return null;
  const used = contextUsed(event.response?.usage);
  if (used === undefined) return null;
  const size = contextWindowFor(event.request);
  if (typeof size !== "number" || !Number.isFinite(size) || size <= 0) {
    return null;
  }
  return { sessionUpdate: "usage_update", used, size };
}

/**
 * Context window of the model a turn ran on, via Flue's `resolveModel`.
 * Unknown providers or models, and lookups that throw, give 0.
 */
export function contextWindowResolver(resolveModel) {
  const cache = new Map();
  return (request) => {
    const provider = request?.providerId;
    const model = request?.requestedModel;
    if (typeof provider !== "string" || typeof model !== "string") return 0;
    const key = `${provider}/${model}`;
    if (cache.has(key)) return cache.get(key);
    let size = 0;
    try {
      const window = resolveModel(key)?.contextWindow;
      if (typeof window === "number" && Number.isFinite(window) && window > 0) {
        size = window;
      }
    } catch {
      size = 0;
    }
    cache.set(key, size);
    return size;
  };
}

/**
 * Route `usage_update`s to the prompt request that owns the submission.
 *
 * `handler` goes to `observe()`. `listen(submissionId, send)` delivers that
 * submission's updates until the returned function is called. The newest
 * update of a submission nobody listens to yet is kept, so a turn that
 * finishes between `dispatch()` and `listen()` is not lost; `listen` replays
 * it. The store is bounded so submissions that are never read cannot grow it.
 */
export function createUsageRouter(contextWindowFor, { maxPending = 64 } = {}) {
  const listeners = new Map();
  const pending = new Map();

  function handler(event) {
    const submissionId = event?.submissionId;
    if (typeof submissionId !== "string" || !submissionId) return;
    const update = usageUpdateFromEvent(event, contextWindowFor);
    if (!update) return;
    const send = listeners.get(submissionId);
    if (send) {
      send(update);
      return;
    }
    pending.delete(submissionId);
    pending.set(submissionId, update);
    while (pending.size > maxPending) {
      pending.delete(pending.keys().next().value);
    }
  }

  function listen(submissionId, send) {
    if (typeof submissionId !== "string" || !submissionId) return () => {};
    listeners.set(submissionId, send);
    const early = pending.get(submissionId);
    if (early) {
      pending.delete(submissionId);
      send(early);
    }
    return () => {
      if (listeners.get(submissionId) === send) listeners.delete(submissionId);
    };
  }

  return { handler, listen };
}
