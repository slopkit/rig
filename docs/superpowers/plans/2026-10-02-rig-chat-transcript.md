# Rig Chat Transcript Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the session detail page's `web-transcript` iframe with the reusable `<slopkit-chat>` element streamed from the ACP WebSocket, keeping `/transcript` as a fallback.

**Architecture:** The ACP WS (`/v1/sessions/:id/acp/ws`) already streams canonical `session/update`; add opt-in history replay behind `?replay=1` so the element shows past turns on open. The page loads `elements.js` + `transport.js` from `https://ui.slopkit.dev/chat/` and connects with `webSocketSource`. The element owns the composer; its `prompt`/`stop` events forward to the existing cookie-authenticated form endpoints. `/transcript` and `web-transcript` stay.

**Tech Stack:** TypeScript (Bun), Elysia WebSocket, `bun test`, browser-native custom elements from `@slopkit/chat`.

**Spec:** `docs/superpowers/specs/2026-10-02-rig-chat-transcript-design.md`

## Global Constraints

- Bun runtime; ESM `.ts` imports (rig uses extensionful `.ts` specifiers).
- No new dependencies in rig.
- The ACP WS backlog replay is **opt-in** (`replay=1`); default behavior for editor clients is unchanged.
- The page keeps the Process tab, category chips, and process-stream logic untouched.
- Do not delete `web-transcript`, `/transcript`, or `transcript-static.ts`.
- Test command: `bun test runtime/tests`. Typecheck: run the repo's existing check script.

## File Structure

- `runtime/src/handlers/acp-ws.ts` — opt-in transcript replay in `onAcpOpen`.
- `runtime/src/routes/acp-ws.ts` — read `replay` from the upgrade query.
- `runtime/tests/acp-ws.test.ts` — replay coverage.
- `runtime/src/web/page.ts` — swap the iframe for `<slopkit-chat>`, drop the page prompt bar, add the fallback link, wire events.
- `runtime/tests/session-detail-page.test.ts` — update page HTML assertions.
- `runtime/package.json` (+ root `package.json` if it tracks the runtime version) — version bump.

---

### Task 1: Opt-in ACP WS transcript replay

**Files:**
- Modify: `runtime/src/handlers/acp-ws.ts`
- Modify: `runtime/src/routes/acp-ws.ts`
- Test: `runtime/tests/acp-ws.test.ts`

**Interfaces:**
- Consumes: `AcpBridge.transcript(sessionId)`, `sessionUpdateNotification(sessionId, update)`.
- Produces: `onAcpOpen(ws, deps, opts?: { replay?: boolean })`; `/v1/sessions/:id/acp/ws?replay=1` replays history before live updates.

- [ ] **Step 1: Write the failing test**

Add to `runtime/tests/acp-ws.test.ts`:

```ts
test("onAcpOpen replays the transcript when replay is set", async () => {
  const store = new SessionStore({ nix: createTestNixBackend() });
  const session = await store.create({ name: "alpha", agent: "deepwriter" });
  const bridge = createAcpBridge();
  bridge.pushUpdate(session.id, {
    sessionUpdate: "user_message_chunk",
    content: { type: "text", text: "first" },
  });
  bridge.pushUpdate(session.id, {
    sessionUpdate: "agent_message_chunk",
    content: { type: "text", text: "second" },
  });
  const { ws, sent } = socket();
  const unsub = onAcpOpen(ws, { store, acp: bridge }, { replay: true });
  expect(sent.map((s) => JSON.parse(s).params.update.sessionUpdate)).toEqual([
    "user_message_chunk",
    "agent_message_chunk",
  ]);
  unsub();
});

test("onAcpOpen does not replay without the flag", async () => {
  const store = new SessionStore({ nix: createTestNixBackend() });
  const session = await store.create({ name: "alpha", agent: "deepwriter" });
  const bridge = createAcpBridge();
  bridge.pushUpdate(session.id, { sessionUpdate: "agent_message_chunk" });
  const { ws, sent } = socket();
  const unsub = onAcpOpen(ws, { store, acp: bridge });
  expect(sent).toHaveLength(0);
  unsub();
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `bun test runtime/tests/acp-ws.test.ts`
Expected: FAIL — `onAcpOpen` ignores the third argument.

- [ ] **Step 3: Implement replay**

`runtime/src/handlers/acp-ws.ts` — change the signature and send history first:

```ts
export function onAcpOpen(
  ws: AcpWs,
  deps: AcpWsDeps,
  opts: { replay?: boolean } = {},
): () => void {
  const session = sessionFor(deps.store, ws.data.params.id);
  if (!session) {
    ws.close(1008, "session gone");
    return () => {};
  }
  if (opts.replay) {
    for (const item of deps.acp.transcript(session.id)) {
      try {
        ws.send(JSON.stringify(sessionUpdateNotification(session.id, item.update)));
      } catch {
        return () => {};
      }
    }
  }
  return deps.acp.subscribe(session.id, (update) => {
    try {
      ws.send(JSON.stringify(sessionUpdateNotification(session.id, update)));
    } catch {
      /* socket closed */
    }
  });
}
```

- [ ] **Step 4: Read the flag in the route**

`runtime/src/routes/acp-ws.ts` — import `t` from `elysia`, declare the query, and pass it through:

```ts
import { Elysia, t } from "elysia";
// …
  .ws("/v1/sessions/:id/acp/ws", {
    query: t.Object({ replay: t.Optional(t.String()) }),
    beforeHandle(/* unchanged */) {},
    open(ws) {
      const unsub = onAcpOpen(
        ws as unknown as AcpWs,
        { store: deps.store, acp: deps.acp },
        { replay: (ws.data as { query?: { replay?: string } }).query?.replay === "1" },
      );
      unsubs.set(ws as object, unsub);
    },
    // message/close unchanged
  });
```

If Elysia's ws typing does not expose `query` on `ws.data`, cast as shown rather than widening the handler signature.

- [ ] **Step 5: Run the test**

Run: `bun test runtime/tests/acp-ws.test.ts`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add runtime/src/handlers/acp-ws.ts runtime/src/routes/acp-ws.ts runtime/tests/acp-ws.test.ts
git commit -m "feat(runtime): replay ACP transcript over the websocket on request"
```

---

### Task 2: Embed `<slopkit-chat>` in the session detail page

**Files:**
- Modify: `runtime/src/web/page.ts`
- Test: `runtime/tests/session-detail-page.test.ts`

**Interfaces:**
- Consumes: Task 1's `?replay=1`; `@slopkit/chat` `elements.js` + `transport.js`; `POST /sessions/:name/prompt`, `POST /sessions/:name/stop`.
- Produces: the session view renders `<slopkit-chat id="pane-session" data-stream="session">` (instead of the iframe) connected to the ACP WS, with prompt/stop wired; a "Plain transcript" fallback link remains.

- [ ] **Step 1: Update the page tests (red)**

In `runtime/tests/session-detail-page.test.ts`:

- Replace the `transcript iframe names the parent token state` test with:

```ts
test("session pane is a slopkit-chat element wired to the ACP socket", () => {
  const html = detailPage("running");
  expect(html).toContain("<slopkit-chat");
  expect(html).toContain('id="pane-session"');
  expect(html).toContain("https://ui.slopkit.dev/chat/elements.js");
  expect(html).toContain("https://ui.slopkit.dev/chat/transport.js");
  expect(html).toContain("/v1/sessions/sess-1/acp/ws?replay=1");
  expect(html).not.toContain("<iframe");
});
```

- Replace the `running session keeps a prompt bar…` test with:

```ts
test("the chat composer events forward to the prompt and stop endpoints", () => {
  const html = detailPage("running");
  expect(html).toContain('"/sessions/warming-up/prompt"');
  expect(html).toContain('"/sessions/warming-up/stop"');
  expect(html).toContain('addEventListener("prompt"');
  expect(html).toContain('addEventListener("stop"');
  expect(html).not.toContain('class="prompt-form"');
});

test("a plain transcript fallback link keeps the token state", () => {
  expect(detailPage("running")).toContain("/transcript?");
  expect(detailPage("running")).toContain("token=missing");
});
```

- Keep the Process-tab tests unchanged (the process pane, chips, frame rendering, filtering).

- [ ] **Step 2: Run tests to verify they fail**

Run: `bun test runtime/tests/session-detail-page.test.ts`
Expected: FAIL — the page still renders the iframe + prompt bar.

- [ ] **Step 3: Swap the iframe for the element**

`runtime/src/web/page.ts`:

- Rename `transcriptIframeSrc` to `transcriptFallbackHref` (keeps building `/transcript?ws=…&status=…&name=…&token=…`). It is now only a fallback link.
- In the `.session-stage` block, replace the `<iframe …>` with:

```html
    <slopkit-chat
      id="pane-session"
      class="log-pane active"
      role="tabpanel"
      data-stream="session"
    ></slopkit-chat>
```

- Remove the `${promptBar(view)}` call and the `promptBar` function. Add a fallback link in the session bar, next to the tabs:

```html
      <a class="plain-transcript" href="${escapeHtml(transcriptFallbackHref(view))}">Plain transcript</a>
```

- [ ] **Step 4: Add the chat module script**

Add a helper that emits a module script (id `chat-script`) after `pageScripts`, gated on `view.tokenState === "valid"` for the connect call. The script:

```html
<script type="module">
  import "https://ui.slopkit.dev/chat/elements.js";
  import { webSocketSource } from "https://ui.slopkit.dev/chat/transport.js";
  const chat = document.getElementById("pane-session");
  const id = ${JSON.stringify(view.id)};
  const wsPath = ${JSON.stringify(`/v1/sessions/${encodeURIComponent(view.id)}/acp/ws?replay=1`)};
  const promptUrl = ${JSON.stringify(`/sessions/${encodeURIComponent(view.name)}/prompt`)};
  const stopUrl = ${JSON.stringify(`/sessions/${encodeURIComponent(view.name)}/stop`)};
  const valid = ${JSON.stringify(view.tokenState === "valid")};
  if (chat && valid) {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    chat.connect(webSocketSource({ url: proto + "//" + location.host + wsPath }));
    chat.addEventListener("prompt", async (ev) => {
      const text = String(ev.detail?.text ?? "").trim();
      if (!text) return;
      await fetch(promptUrl, {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
        body: new URLSearchParams({ prompt: text }),
      });
    });
    chat.addEventListener("stop", () => {
      void fetch(stopUrl, { method: "POST" });
    });
    chat.addEventListener("status", (ev) => {
      const el = document.getElementById("stream-status");
      if (!el) return;
      const map = { connecting: "Connecting…", open: "Streaming live.", closed: "Disconnected", error: "Stream error — check API token in Settings." };
      el.textContent = map[ev.detail?.status] ?? "";
    });
  }
</script>
```

`id` is unused by the script once `wsPath` is prebuilt; drop the `id` line.

- [ ] **Step 5: Remove the dead prompt-form handler**

In the inline `extra` script, delete the `promptForm` / `submit` block (now owned by the element). Keep everything else (tabs, process stream).

- [ ] **Step 6: Size the element**

In `DETAIL_CSS`, ensure the element fills the stage, e.g.:

```css
.session-stage > slopkit-chat.log-pane { min-height: 0; height: 100%; }
```

- [ ] **Step 7: Run the page tests**

Run: `bun test runtime/tests/session-detail-page.test.ts`
Expected: PASS.

- [ ] **Step 8: Run the runtime suite**

Run: `bun test runtime/tests`
Expected: PASS (no new failures beyond the repo's documented pre-existing ones).

- [ ] **Step 9: Commit**

```bash
git add runtime/src/web/page.ts runtime/tests/session-detail-page.test.ts
git commit -m "feat(runtime): render the session transcript with the chat element"
```

---

### Task 3: Version bump, docs, and full verification

**Files:**
- Modify: `runtime/package.json` (and the root `package.json` if it tracks the runtime version)
- Modify: `runtime/README.md` (session detail / transcript section)
- Test: `runtime/tests` + repo typecheck

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces: a released runtime version; docs naming the element, the `?replay=1` flag, and the fallback.

- [ ] **Step 1: Bump the version**

Per `runtime/AGENTS.md` / root [`AGENTS.md`](../../../AGENTS.md), bump `runtime/package.json` `version` (minor) and mirror it in the root `package.json` if the repo keeps them in sync.

- [ ] **Step 2: Document the transcript**

Update the runtime README's session/transcript section:

- The session tab is the reusable `<slopkit-chat>` element loaded from `https://ui.slopkit.dev/chat/`.
- It streams `/v1/sessions/:id/acp/ws?replay=1` (canonical ACP `session/update`, history replayed on open).
- The composer posts to `/sessions/:name/prompt` and `/sessions/:name/stop`.
- `/transcript` remains a plain fallback.

- [ ] **Step 3: Run the full suite and typecheck**

Run: `bun test runtime/tests` and the repo's check/typecheck script.
Expected: PASS; record any pre-existing failures explicitly.

- [ ] **Step 4: Commit**

```bash
git add runtime/package.json package.json runtime/README.md
git commit -m "docs(runtime): describe the chat transcript and bump version"
```

---

## Self-Review

**Spec coverage:** element + transport load (Task 2), ACP `?replay=1` history (Task 1), prompt/stop wiring (Task 2), fallback retained (Task 2), tests + docs + version (Tasks 1–3). Library reconnect/heartbeat is explicitly parked.

**Placeholder scan:** No TBD. The one ambiguity — asserting `action="…"` vs the fetch URL — is resolved by asserting the fetch endpoint string that the implementation emits.

**Type consistency:** `onAcpOpen(ws, deps, opts?)` is the only signature change; the element API (`connect`, `prompt`/`stop`/`status` events) matches `@slopkit/chat`'s `elements/chat.tsx`.

**Known limit:** no browser test; the element loads from `ui.slopkit.dev`, so a live deploy is required for a human check. The Process tab is untouched and still covered by existing tests.
