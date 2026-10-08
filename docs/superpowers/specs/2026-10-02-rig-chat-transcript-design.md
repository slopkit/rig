# Design: Runtime session transcript on `<slopkit-chat>`

**Status:** Draft
**Date:** 2026-10-02
**Related:** [ACP WebSocket transport](./2026-10-02-acp-websocket-transport-design.md), viber-kit `docs/superpowers/specs/2026-10-02-slopkit-chat-component-design.md`, runtime [`AGENTS.md`](../../../AGENTS.md)

## Problem

The session detail page embeds the React `web-transcript` app in an iframe
(`/transcript?ws=…&status=…`) that consumes rig's mapped `LogFrame` stream. The
ACP WebSocket transport now exposes canonical `session/update` on
`/v1/sessions/:id/acp/ws`, and the reusable `@slopkit/chat` element (deployed at
`https://ui.slopkit.dev/chat/`) already renders ACP updates and owns a composer.
Maintaining a second transcript renderer is duplicated effort.

## Decision

Replace the iframe with the reusable `<slopkit-chat>` element.

- **Element + transport:** the page loads `elements.js` and `transport.js` from
  `https://ui.slopkit.dev/chat/` by explicit URL in its module script (no new
  importmap entries; robust against extensionless resolution).
- **Stream:** connect with `webSocketSource({ url })` to
  `/v1/sessions/:id/acp/ws?replay=1`. The library's default decode unwraps
  `session/update` envelopes; rig's updates are already ACP.
- **History:** `onAcpOpen` gains backlog replay **behind `?replay=1`**. When set,
  it sends `bridge.transcript(session.id)` as `session/update` notifications
  before subscribing. Editor ACP clients that do not pass `replay` keep today's
  behavior (`session/load` is the canonical history path).
- **Composer:** the element owns prompt and stop. Its `prompt` event forwards to
  the existing cookie-authenticated `POST /sessions/:name/prompt`; its `stop`
  event forwards to `POST /sessions/:name/stop`. The page-level `prompt-bar` is
  removed for the session view (one composer).
- **Fallback:** keep the `/transcript` route and the `web-transcript` build; the
  page links to the plain transcript as a fallback. Removing `web-transcript` is
  a later change.
- **Auth:** the WS upgrade uses the existing token cookie;
  `authorizeSessionUpgrade` already reads it.

## Non-goals

- Deleting `web-transcript` or the `/transcript` route.
- Library reconnect/heartbeat (parked; `webSocketSource` is receive-only and
  does not auto-reconnect). Rig's runtime is self-hosted without a Cloudflare
  idle-drop, so a page reload is the interim recovery.
- Changes to the Process tab, categories, or process frames.

## Tests

- `runtime/tests/acp-ws.test.ts`: `onAcpOpen` with `replay` sends the recorded
  transcript as `session/update` notifications, then streams live; without
  `replay` it only streams live.
- `runtime/tests/session-detail-page.test.ts`: the session view renders
  `<slopkit-chat>`, loads the chat bundle, connects with the ACP WS path plus
  `replay=1`, wires `prompt`/`stop`, and no longer renders the transcript
  iframe or the page prompt bar.
- `runtime/tests/transcript-static.test.ts`: unchanged; `/transcript` still
  serves.

## Contract and versioning

The `?replay=1` query is additive. The page HTML contract changes (iframe →
element). Bump `runtime/package.json` `version` and the root monorepo version per
[`AGENTS.md`](../../../AGENTS.md); no backward-compatibility shims.

## Open questions

- Should the fallback link be a small "Plain transcript" affordance in the
  session toolbar, or a hidden route only? Default: a small link.

## As built (3534d24)

The runtime no longer hardcodes `https://ui.slopkit.dev/`. Every page served by
[`web.rs`](../../../runtime-rs/crates/rig-runtime/src/web.rs) resolves the SlopKit UI base
at render time from the environment, so the chat bundle, the stylesheet, and the UI scripts
all come from one configurable host.

- `kit_base()` reads `SLOPKIT_UI_BASE` and falls back to `https://ui.slopkit.dev/`
  (`DEFAULT_KIT_BASE`). `kit_base_from` normalizes the value to a trailing slash and accepts
  only an absolute `http(s)` URL or a root-relative path (`/assets/ui`). Anything else
  (`javascript:…`, `//evil.example/`, prose, markup) falls back to the default, so an
  operator cannot inject markup through the variable.
- The base reaches the page four ways: `data-kit-base` on `<html>`,
  `<meta name="slopkit-ui-base">`, `globalThis.__SLOPKIT_UI_BASE__`, and the import map.
- That import map maps `@slopkit/` to the base, `@slopkit/chat` to
  `chat/elements.js`, and `@slopkit/chat/transport` to `chat/transport.js`. The chat
  script therefore imports `@slopkit/chat` and `@slopkit/chat/transport` instead of two
  full URLs, and the stylesheet link and the `@slopkit/vk-all.js` import resolve through
  the same base. So the decision above holds ("elements.js" and "transport.js" from the
  UI bundle), but by way of one import map entry rather than an explicit URL per file.
- Tests: `kit_base_defaults_and_normalizes`, `kit_base_rejects_unsafe_values`, and the head
  test that asserts `data-kit-base` and the global are present in the served document.

`SLOPKIT_UI_BASE` is a runtime environment variable, not a `rig` config key; the deploy
manifests do not set it, so both the relay and a local runtime use the default.
