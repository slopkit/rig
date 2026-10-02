# ACP WebSocket Transport Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Expose a bidirectional ACP WebSocket at `/v1/sessions/:id/acp/ws` that streams raw `session/update` notifications and accepts JSON-RPC requests.

**Architecture:** A bridge subscription observes every raw ACP update; a thin handler adapts WebSocket messages to the existing `handleAcpRequest` JSON-RPC server, and pushes notifications back. The HTTP `/acp` endpoint and logs WS are untouched.

**Tech Stack:** Bun, Elysia 1.4 WebSockets, `bun:test`, `json-rpc-2.0`.

**Spec:** `docs/superpowers/specs/2026-10-02-acp-websocket-transport-design.md`

## Global Constraints

- ESM with explicit `.ts` import specifiers (rig convention).
- No backward-compatibility shims (rig `AGENTS.md`).
- Bump `runtime/package.json` `version` (and the root `package.json` version) — this changes the runtime API contract.
- Tests: `bun test runtime/tests`. Keep output pristine.

---

### Task 1: Bridge subscription and notification envelope

**Files:**
- Modify: `runtime/src/acp.ts`
- Test: `runtime/tests/acp.test.ts`

**Interfaces:**
- Produces: `AcpBridge.subscribe(sessionId, listener): () => void`; `sessionUpdateNotification(sessionId, update): { jsonrpc: "2.0"; method: "session/update"; params: { sessionId: string; update: unknown } }`.

- [ ] **Step 1: Write the failing test**

Append to `runtime/tests/acp.test.ts` (inside the existing `describe`):

```ts
test("subscribe receives raw updates and stops after unsubscribe", () => {
  const bridge = createAcpBridge();
  const seen: unknown[] = [];
  const unsub = bridge.subscribe("s1", (update) => seen.push(update));
  bridge.pushUpdate("s1", {
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text: "hi" },
  });
  unsub();
  bridge.pushUpdate("s1", {
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text: "after" },
  });
  expect(seen).toEqual([
    { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "hi" } },
  ]);
});
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `bun test runtime/tests/acp.test.ts`
Expected: FAIL — `bridge.subscribe is not a function`.

- [ ] **Step 3: Add the subscription**

In `runtime/src/acp.ts`:

Add to the `AcpBridge` type:

```ts
export type AcpBridge = {
  drainUpdates(sessionId: string): AcpUpdate[];
  pushUpdate(sessionId: string, update: unknown): void;
  transcript(sessionId: string): AcpUpdate[];
  subscribe(sessionId: string, listener: (update: unknown) => void): () => void;
};
```

Change `AcpBridgeInternal`:

```ts
type AcpBridgeInternal = AcpBridge & {
  _workReplayed: Set<string>;
};
```

In `createAcpBridge`, add the subscriber map and wire it into `pushUpdate`, then add `subscribe`:

```ts
export function createAcpBridge(opts?: { logs?: SessionLogStore }): AcpBridge {
  const logs = opts?.logs ?? getSessionLogStore();
  const pending = new Map<string, AcpUpdate[]>();
  const history = new Map<string, AcpUpdate[]>();
  const subscribers = new Map<string, Set<(update: unknown) => void>>();
  const workReplayed = new Set<string>();
  const bridge: AcpBridgeInternal = {
    pushUpdate(sessionId, update) {
      const item: AcpUpdate = {
        sessionId,
        update,
        at: new Date().toISOString(),
      };
      const nextPending = pending.get(sessionId) ?? [];
      nextPending.push(item);
      pending.set(sessionId, nextPending);
      const nextHistory = history.get(sessionId) ?? [];
      nextHistory.push(item);
      history.set(sessionId, nextHistory);
      const part = sessionPartFromAcp(update);
      logs.append(sessionId, {
        stream: "session",
        text: formatAcpUpdateForLog(update),
        at: item.at,
        kind: part.kind,
        ...(part.tool ? { tool: part.tool } : {}),
      });
      const subs = subscribers.get(sessionId);
      if (subs) {
        for (const listener of subs) listener(update);
      }
    },
    drainUpdates(sessionId) {
      const list = pending.get(sessionId) ?? [];
      pending.set(sessionId, []);
      return list;
    },
    transcript(sessionId) {
      return history.get(sessionId) ?? [];
    },
    subscribe(sessionId, listener) {
      let set = subscribers.get(sessionId);
      if (!set) {
        set = new Set();
        subscribers.set(sessionId, set);
      }
      set.add(listener);
      return () => {
        set!.delete(listener);
        if (set!.size === 0) {
          subscribers.delete(sessionId);
        }
      };
    },
    _workReplayed: workReplayed,
  };
  if (!sharedBridge) sharedBridge = bridge;
  return bridge;
}
```

Add the notification helper near the `AcpUpdate` type:

```ts
export type AcpUpdateNotification = {
  jsonrpc: "2.0";
  method: "session/update";
  params: { sessionId: string; update: unknown };
};

export function sessionUpdateNotification(
  sessionId: string,
  update: unknown,
): AcpUpdateNotification {
  return {
    jsonrpc: "2.0",
    method: "session/update",
    params: { sessionId, update },
  };
}
```

- [ ] **Step 4: Run the test to verify it passes**

Run: `bun test runtime/tests/acp.test.ts`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime/src/acp.ts runtime/tests/acp.test.ts
git commit -m "feat(runtime): add ACP bridge subscription and update notification"
```

---

### Task 2: Extract shared session-upgrade auth

**Files:**
- Create: `runtime/src/handlers/session-upgrade-auth.ts`
- Modify: `runtime/src/handlers/logs-ws.ts`
- Modify: `runtime/src/routes/logs-ws.ts`
- Modify: `runtime/tests/logs-ws.test.ts`

**Interfaces:**
- Consumes: `extractAccessToken`, `accessTokenOk` from `../auth.ts`; `readCookie`, `TOKEN_COOKIE` from `../web/token-cookie.ts`.
- Produces: `authorizeSessionUpgrade(request, sessionId, token, store, set): { error: string } | undefined`.

- [ ] **Step 1: Create the shared helper**

Create `runtime/src/handlers/session-upgrade-auth.ts`:

```ts
import type { SessionStore } from "../sessions.ts";
import { accessTokenOk, extractAccessToken } from "../auth.ts";
import { readCookie, TOKEN_COOKIE } from "../web/token-cookie.ts";

/** Authorize a WebSocket upgrade for a session by id or name. */
export function authorizeSessionUpgrade(
  request: Request,
  sessionId: string,
  token: string,
  store: SessionStore,
  set: { status: number },
): { error: string } | undefined {
  const url = new URL(request.url);
  const presented =
    extractAccessToken(request, url) ??
    readCookie(request.headers.get("cookie"), TOKEN_COOKIE);
  if (!accessTokenOk(presented, token)) {
    set.status = 401;
    return { error: "unauthorized" };
  }
  const session = store.get(sessionId) ?? store.getByName(sessionId);
  if (!session) {
    set.status = 404;
    return { error: "not found" };
  }
  return undefined;
}
```

- [ ] **Step 2: Point logs-ws at the shared helper**

In `runtime/src/handlers/logs-ws.ts`, remove the `authorizeLogsUpgrade` function and the now-unused imports (`extractAccessToken`, `accessTokenOk`, `readCookie`, `TOKEN_COOKIE`), and re-export the shared helper under the existing name so the route and tests keep their import:

```ts
export { authorizeSessionUpgrade as authorizeLogsUpgrade } from "./session-upgrade-auth.ts";
```

In `runtime/src/routes/logs-ws.ts`, no change is needed if the handler still exports `authorizeLogsUpgrade`.

- [ ] **Step 3: Run the logs-ws tests**

Run: `bun test runtime/tests/logs-ws.test.ts`
Expected: PASS unchanged (the behavior is identical).

- [ ] **Step 4: Commit**

```bash
git add runtime/src/handlers/session-upgrade-auth.ts runtime/src/handlers/logs-ws.ts
git commit -m "refactor(runtime): share session WebSocket upgrade auth"
```

---

### Task 3: ACP WebSocket handler

**Files:**
- Create: `runtime/src/handlers/acp-ws.ts`
- Test: `runtime/tests/acp-ws.test.ts`

**Interfaces:**
- Consumes: `AcpBridge`, `handleAcpRequest`, `sessionUpdateNotification`, `JsonRpcRequest`, `RunHarnessFn` from `../acp.ts`; `bytesToUtf8` from `../bytes.ts`; `SessionStore` from `../sessions.ts`; `runSessionHarness` from `../harness-runner.ts`.
- Produces: `AcpWs` type; `onAcpOpen(ws, deps): () => void`; `onAcpMessage(ws, deps, message): Promise<void>`.

- [ ] **Step 1: Write the failing test**

Create `runtime/tests/acp-ws.test.ts`:

```ts
import { describe, expect, test } from "bun:test";
import { onAcpMessage, onAcpOpen, type AcpWs } from "../src/handlers/acp-ws.ts";
import { createAcpBridge, type RunHarnessFn } from "../src/acp.ts";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

const stubHarness: RunHarnessFn = async (_session, work) => ({
  code: 0,
  stopReason: "end_turn",
  output: `ran: ${work?.prompt ?? ""}`,
});

function socket(id = "alpha") {
  const sent: string[] = [];
  const closed: number[] = [];
  const ws: AcpWs = {
    send: (data) => {
      sent.push(typeof data === "string" ? data : String(data));
    },
    close: (code) => {
      closed.push(code ?? 0);
    },
    data: { params: { id } },
  };
  return { ws, sent, closed };
}

describe("ACP websocket handler", () => {
  test("onAcpOpen streams session/update notifications and unsubscribes", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const session = await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    const unsub = onAcpOpen(ws, { store, acp: bridge });
    bridge.pushUpdate(session.id, {
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "hi" },
    });
    unsub();
    expect(sent).toHaveLength(1);
    expect(JSON.parse(sent[0]!)).toMatchObject({
      method: "session/update",
      params: {
        sessionId: session.id,
        update: { sessionUpdate: "agent_message_chunk" },
      },
    });
  });

  test("onAcpMessage runs session/prompt and replies with the result", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    const created = await store.create({ name: "alpha", agent: "deepwriter" });
    await store.whenReady(created.id);
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    await onAcpMessage(
      ws,
      { store, acp: bridge, runHarness: stubHarness },
      JSON.stringify({ jsonrpc: "2.0", id: 1, method: "session/prompt", params: { prompt: "go" } }),
    );
    const response = sent.map((s) => JSON.parse(s)).find((m) => m.id === 1);
    expect(response).toBeDefined();
    expect(response.result.stopReason).toBe("end_turn");
  });

  test("onAcpMessage returns method-not-found for an unknown method", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    await onAcpMessage(
      ws,
      { store, acp: bridge, runHarness: stubHarness },
      JSON.stringify({ jsonrpc: "2.0", id: 9, method: "nope", params: {} }),
    );
    const response = sent.map((s) => JSON.parse(s)).find((m) => m.id === 9);
    expect(response.error.code).toBe(-32601);
  });

  test("onAcpMessage returns a parse error for malformed JSON", async () => {
    const store = new SessionStore({ nix: createTestNixBackend() });
    await store.create({ name: "alpha", agent: "deepwriter" });
    const bridge = createAcpBridge();
    const { ws, sent } = socket();
    await onAcpMessage(ws, { store, acp: bridge }, "not json");
    expect(JSON.parse(sent[0]!)).toMatchObject({ error: { code: -32700 } });
  });
});
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `bun test runtime/tests/acp-ws.test.ts`
Expected: FAIL — `../src/handlers/acp-ws.ts` does not exist.

- [ ] **Step 3: Write the handler**

Create `runtime/src/handlers/acp-ws.ts`:

```ts
import type { SessionStore } from "../sessions.ts";
import type { SessionRecord } from "../backends/types.ts";
import {
  handleAcpRequest,
  sessionUpdateNotification,
  type AcpBridge,
  type JsonRpcRequest,
  type RunHarnessFn,
} from "../acp.ts";
import { bytesToUtf8 } from "../bytes.ts";
import { runSessionHarness } from "../harness-runner.ts";

export type AcpWs = {
  send: (data: string | ArrayBuffer | Uint8Array) => unknown;
  close: (code?: number, reason?: string) => unknown;
  data: { params: { id: string }; id?: string };
};

export type AcpWsDeps = {
  store: SessionStore;
  acp: AcpBridge;
  runHarness?: RunHarnessFn;
};

function sessionFor(
  store: SessionStore,
  idOrName: string,
): SessionRecord | undefined {
  return store.get(idOrName) ?? store.getByName(idOrName);
}

/** Subscribe to the session's raw ACP updates; returns unsubscribe. */
export function onAcpOpen(ws: AcpWs, deps: AcpWsDeps): () => void {
  const session = sessionFor(deps.store, ws.data.params.id);
  if (!session) {
    ws.close(1008, "session gone");
    return () => {};
  }
  return deps.acp.subscribe(session.id, (update) => {
    try {
      ws.send(JSON.stringify(sessionUpdateNotification(session.id, update)));
    } catch {
      /* socket closed */
    }
  });
}

/** Handle one JSON-RPC message; replies only when the request has an id. */
export async function onAcpMessage(
  ws: AcpWs,
  deps: AcpWsDeps,
  message: unknown,
): Promise<void> {
  let request: JsonRpcRequest;
  try {
    request = JSON.parse(bytesToUtf8(message)) as JsonRpcRequest;
  } catch {
    ws.send(
      JSON.stringify({
        jsonrpc: "2.0",
        id: null,
        error: { code: -32700, message: "Parse error" },
      }),
    );
    return;
  }

  const session = sessionFor(deps.store, ws.data.params.id);
  if (!session) {
    ws.close(1008, "session gone");
    return;
  }

  let live = session;
  if (request.method === "session/prompt") {
    await deps.store.whenReady(session.id);
    live = deps.store.get(session.id) ?? session;
    if (live.status === "creating") {
      live = await deps.store.whenSettled(live.id);
    }
    if (live.status !== "running" && live.status !== "idle") {
      if (request.id != null) {
        ws.send(
          JSON.stringify({
            jsonrpc: "2.0",
            id: request.id,
            error: {
              code: -32000,
              message: `cannot use ACP while session is ${live.status}`,
            },
          }),
        );
      }
      return;
    }
  }

  const response = await handleAcpRequest(
    deps.acp,
    live,
    request,
    deps.runHarness ?? runSessionHarness,
  );
  if (request.id != null && response) {
    ws.send(JSON.stringify(response));
  }
}
```

- [ ] **Step 4: Run the test to verify it passes**

Run: `bun test runtime/tests/acp-ws.test.ts`
Expected: PASS (4 tests).

- [ ] **Step 5: Commit**

```bash
git add runtime/src/handlers/acp-ws.ts runtime/tests/acp-ws.test.ts
git commit -m "feat(runtime): add ACP WebSocket handler"
```

---

### Task 4: ACP WebSocket route

**Files:**
- Create: `runtime/src/routes/acp-ws.ts`
- Modify: `runtime/src/routes/index.ts`

**Interfaces:**
- Consumes: `authorizeSessionUpgrade`, `onAcpOpen`, `onAcpMessage`, `AcpWs`, `RuntimeDeps`.
- Produces: `acpWsRoutes(deps)` composed into the runtime app.

- [ ] **Step 1: Write the route**

Create `runtime/src/routes/acp-ws.ts`:

```ts
import { Elysia } from "elysia";
import type { RuntimeDeps } from "../app/deps.ts";
import { authorizeSessionUpgrade } from "../handlers/session-upgrade-auth.ts";
import { onAcpMessage, onAcpOpen, type AcpWs } from "../handlers/acp-ws.ts";

const unsubs = new WeakMap<object, () => void>();

/** Bidirectional ACP over WebSocket for one session. */
export function acpWsRoutes(deps: RuntimeDeps) {
  return new Elysia({ name: "acp-ws" }).ws("/v1/sessions/:id/acp/ws", {
    beforeHandle({ request, params, set }) {
      return authorizeSessionUpgrade(
        request,
        params.id,
        deps.token,
        deps.store,
        set,
      );
    },
    open(ws) {
      const unsub = onAcpOpen(ws as unknown as AcpWs, {
        store: deps.store,
        acp: deps.acp,
      });
      unsubs.set(ws as object, unsub);
    },
    message(ws, message) {
      void onAcpMessage(ws as unknown as AcpWs, {
        store: deps.store,
        acp: deps.acp,
      }, message);
    },
    close(ws) {
      unsubs.get(ws as object)?.();
      unsubs.delete(ws as object);
    },
  });
}
```

- [ ] **Step 2: Compose the route**

In `runtime/src/routes/index.ts`, import and register it:

```ts
import { acpWsRoutes } from "./acp-ws.ts";
```

```ts
    .use(acpWsRoutes(deps))
```

Place it next to the other WS routes (`attachWsRoutes`, `shellWsRoutes`, `logsWsRoutes`).

- [ ] **Step 3: Run the runtime test suite**

Run: `bun test runtime/tests`
Expected: all pass.

- [ ] **Step 4: Commit**

```bash
git add runtime/src/routes/acp-ws.ts runtime/src/routes/index.ts
git commit -m "feat(runtime): expose ACP WebSocket route"
```

---

### Task 5: Version bump and full verification

**Files:**
- Modify: `runtime/package.json`
- Modify: `package.json` (root)

- [ ] **Step 1: Bump versions**

Bump `runtime/package.json` and the root `package.json` `version` from the current value to the next patch (e.g. `0.4.47` → `0.4.48`). Keep them in step.

- [ ] **Step 2: Run the full test suite**

Run: `bun test rig/tests runtime/tests client/tests`
Expected: all pass, pristine output.

- [ ] **Step 3: Commit**

```bash
git add package.json runtime/package.json
git commit -m "chore(release): bump runtime for ACP WebSocket transport"
```

---

## Self-Review

**Spec coverage:** bridge subscription (Task 1), shared upgrade auth (Task 2), WS handler (Task 3), route (Task 4), contract/version (Task 5). All spec sections mapped.

**Placeholders:** none; every step has concrete code or an exact command.

**Type consistency:** `AcpBridge.subscribe` (Task 1) is used by `onAcpOpen` (Task 3); `sessionUpdateNotification` (Task 1) is used by the handler (Task 3); `authorizeSessionUpgrade` (Task 2) is used by the route (Task 4); `AcpWsData`/`AcpWsDeps` names match across the handler and route. `RuntimeDeps` already carries `token`, `store`, `acp`.
