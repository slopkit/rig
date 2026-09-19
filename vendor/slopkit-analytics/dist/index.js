// src/auth.ts
function authorizationHeader(writeKey) {
  if (!writeKey)
    return {};
  return { authorization: `Basic ${btoa(`${writeKey}:`)}` };
}

// src/chunk.ts
var encoder = new TextEncoder;
function jsonByteLength(value) {
  return encoder.encode(JSON.stringify(value)).length;
}
function packChunks(items, maxBytes, envelope) {
  const chunks = [];
  let current = [];
  for (const item of items) {
    const next = [...current, item];
    if (jsonByteLength(envelope(next)) <= maxBytes) {
      current = next;
      continue;
    }
    if (current.length > 0)
      chunks.push(current);
    current = [item];
  }
  if (current.length > 0)
    chunks.push(current);
  return chunks;
}

// src/lifecycle.ts
function bindPageLifecycle(flushQuiet) {
  if (typeof document === "undefined" || typeof window === "undefined") {
    return () => {};
  }
  const onHide = () => {
    if (document.visibilityState === "hidden")
      flushQuiet();
  };
  document.addEventListener("visibilitychange", onHide);
  window.addEventListener("pagehide", flushQuiet);
  return () => {
    document.removeEventListener("visibilitychange", onHide);
    window.removeEventListener("pagehide", flushQuiet);
  };
}

// src/types.ts
var LOCAL_COLLECTOR = "http://127.0.0.1:7410";
var SINGLE_ITEM_MAX_BYTES = 32768;
var EVENT_BATCH_MAX_BYTES = 4194304;
var METRIC_BATCH_MAX_BYTES = 32768;
// src/index.ts
function trimHost(host) {
  return host.replace(/\/+$/, "");
}
function createAnalytics(opts) {
  const host = trimHost(opts.host);
  const fetchImpl = opts.fetchImpl ?? fetch;
  const flushIntervalMs = opts.flushIntervalMs ?? 1000;
  const keepalive = typeof document !== "undefined";
  let queue = [];
  function enqueue(kind, body) {
    if (kind === "metric" && (typeof body.value !== "number" || !Number.isFinite(body.value))) {
      return;
    }
    if (kind === "event") {
      const hasIdentity = Boolean(body.userId) || Boolean(body.anonymousId);
      if (!hasIdentity)
        return;
      if (body.type === "track" && (typeof body.event !== "string" || body.event.trim() === "")) {
        return;
      }
    }
    const next = { ...body };
    if (!next.messageId)
      next.messageId = crypto.randomUUID();
    if (kind === "event" && !next.timestamp)
      next.timestamp = new Date().toISOString();
    if (kind === "metric" && !next.time)
      next.time = new Date().toISOString();
    if (jsonByteLength(next) > SINGLE_ITEM_MAX_BYTES)
      return;
    if (kind === "metric" && jsonByteLength({ metrics: [next] }) > METRIC_BATCH_MAX_BYTES)
      return;
    queue.push({ kind, body: next });
  }
  function eventMethod(type) {
    return (body) => enqueue("event", { ...body, type });
  }
  let flush;
  const flushQuiet = () => {
    flush().catch(() => {});
  };
  async function post(path, body) {
    const headers = {
      "content-type": "application/json",
      ...authorizationHeader(opts.writeKey)
    };
    return fetchImpl(`${host}${path}`, {
      method: "POST",
      headers,
      body: JSON.stringify(body),
      keepalive
    });
  }
  function retriable(status) {
    return status >= 500;
  }
  async function postChunk(path, body, items, failed) {
    try {
      const res = await post(path, body);
      if (res.ok)
        return null;
      if (retriable(res.status))
        failed.push(...items);
      return new Error(`${path} ${res.status}`);
    } catch (err) {
      failed.push(...items);
      return err instanceof Error ? err : new Error(String(err));
    }
  }
  let tail = Promise.resolve();
  function runFlush() {
    const run = tail.then(() => flushOnce());
    tail = run.catch(() => {});
    return run;
  }
  flush = runFlush;
  let timer;
  if (flushIntervalMs > 0) {
    timer = setInterval(flushQuiet, flushIntervalMs);
    timer.unref?.();
  }
  const unbindPage = bindPageLifecycle(flushQuiet);
  function close() {
    if (timer)
      clearInterval(timer);
    unbindPage();
  }
  async function flushOnce() {
    if (queue.length === 0)
      return;
    const snapshot = queue;
    queue = [];
    const events = snapshot.filter((i) => i.kind === "event");
    const metrics = snapshot.filter((i) => i.kind === "metric");
    const eventChunks = packChunks(events, EVENT_BATCH_MAX_BYTES, (batch) => ({ batch: batch.map((i) => i.body) }));
    const metricChunks = packChunks(metrics, METRIC_BATCH_MAX_BYTES, (batch) => ({ metrics: batch.map((i) => i.body) }));
    const failed = [];
    const errors = await Promise.all([
      ...eventChunks.map((chunk) => postChunk("/v1/batch", { batch: chunk.map((i) => i.body) }, chunk, failed)),
      ...metricChunks.map((chunk) => postChunk("/v1/metrics", { metrics: chunk.map((i) => i.body) }, chunk, failed))
    ]);
    if (failed.length > 0)
      queue = [...failed, ...queue];
    const first = errors.find((e) => e);
    if (first)
      throw first;
  }
  return {
    events: {
      track: eventMethod("track"),
      identify: eventMethod("identify"),
      page: eventMethod("page"),
      screen: eventMethod("screen"),
      group: eventMethod("group"),
      alias: eventMethod("alias")
    },
    metrics: {
      record(name, value, recordOpts) {
        enqueue("metric", { name, value, ...recordOpts });
      },
      recordMany(points) {
        for (const point of points)
          enqueue("metric", { ...point });
      }
    },
    flush,
    close
  };
}
export {
  EVENT_BATCH_MAX_BYTES,
  LOCAL_COLLECTOR,
  METRIC_BATCH_MAX_BYTES,
  SINGLE_ITEM_MAX_BYTES,
  createAnalytics
};
