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
  a later change. *(The link is gone as of `f721cae`: the route and build stay,
  but no page in this repo reaches them. See
  [As built (f721cae)](#as-built-f721cae).)*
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

## As built (3cb99fa)

The session page now tells the chat element which session it is showing, so the element reads
the session data routes for itself. The commit names its Context, Files, Git, and Diff tabs as
the readers. Those tabs belong to the element, which is outside this repo.

- `SessionDetailView` gains `agent: String`, filled from `session.agent` in `detail_view`
  ([`web.rs`](../../../runtime-rs/crates/rig-runtime/src/web.rs)). `chat_script` serializes it
  into a new `__AGENT__` placeholder beside `__SESSION_ID__` (both via
  `serde_json::to_string`, `""` when serialization fails), and `CHAT_SCRIPT` calls the element
  with it before it connects the ACP source:

  ```js
  chat.setSession({ baseUrl: location.origin, sessionId, agent });
  ```

  The call sits in the `valid` branch. When the credential is not valid, the page marks the
  element `disabled` and never calls `setSession`, so no read happens without a credential.
- `baseUrl` is the page's own origin, so the element's requests are same-origin and the
  `rig-runtime-token` cookie authenticates them. `session_data_auth` in
  [`main.rs`](../../../runtime-rs/crates/rig-runtime/src/main.rs) accepts that cookie through
  `authorized` on every token-scoped session data route (`/context`, `/files`, `/git/status`,
  `/git/diff`). The
  wildcard CORS on those routes (see the
  [token-scoped session data routes](./2026-10-08-flue-hooks-and-session-tokens-design.md)) is
  for a direct-mode embed on another origin and plays no part here.
- `SLOPKIT_UI_BASE` still resolves the element bundle and its `setSession` contract (see
  [As built (3534d24)](#as-built-3534d24)). This repo supplies `baseUrl`, `sessionId`, and
  `agent`. Whether the element sends credentials on those same-origin fetches is that bundle's
  behavior. A same-origin `fetch` carries cookies by default, but nothing here asserts it.
- No test covers the substitution. The three tests in `web.rs`
  (`kit_base_defaults_and_normalizes`, `kit_base_rejects_unsafe_values`,
  `document_head_carries_the_base`) are all about the UI base, and nothing asserts `__AGENT__`
  or the `setSession` call.
- Unverified, and worth a look: `create_session` takes `agent` from the request body verbatim,
  and `serde_json` escapes quotes and backslashes but not `<` or `/`, so an agent ref containing
  `</script>` would close the inline module script. Reaching it needs a create request or a
  trigger config, either of which already carries credentials.

### Docs still to update

[`AGENTS.md`](../../../AGENTS.md) is an agent instruction file, so this change did not touch
it. Its Sessions paragraph was already stale before this commit and stays so. It calls the
Session tab a same-origin `/transcript` iframe with the AI Elements renderer, where the tab is
the `<slopkit-chat>` element and `/transcript` survives as the fallback link. It also does not
say that the page passes the session id and agent to the element, or that the element reads the
context and git routes itself.

## As built (f721cae)

The session page lost two pieces of chrome, and the ACP bridge gained a tool-label pass.
The `/transcript` route, the `/v1/sessions/:id/acp/ws` transport, and the `?replay=1`
contract above are unchanged.

The transcript link and the status line are gone from the served page.
`render_detail_page` no longer emits `<a class="plain-transcript" href="…">Plain
transcript</a>`, and `transcript_fallback_href` and `encode_query` went with it
([`web.rs`](../../../runtime-rs/crates/rig-runtime/src/web.rs)). `SessionDetailView` drops
`progress`, which existed only to feed the link's `progress=` query parameter. The
`#stream-status` paragraph is gone in both token states, along with its `.stream-status`
CSS, the `white-space: normal` phone rule, and the `statusEl` writes (streaming,
disconnected, error). The log socket still connects, pings, and reconnects. The
missing-token case is the single `.session-auth-hint` banner.

The tests now assert absence. `an_anonymous_session_page_explains_the_token` checks that
`id="stream-status"` is missing in both token states and that `plain-transcript` is
missing on the valid page. `served_session_page_has_the_compact_chrome_hooks` dropped
both needles from its list, and `session_page_status_wraps_and_controls_meet_touch_height`
no longer looks for the stream-status wrap rule.

The bridge normalizes tool labels. `normalize_tool_update` in
[`acp.rs`](../../../runtime-rs/crates/rig-runtime-core/src/acp.rs) runs in `push_update`
and in `ensure_transcript_loaded`, so a stored update goes through it too. For `tool_call` and
`tool_call_update` only, it sets `name` from a known alias (`read_file`, `view`, `cat` to
`read`; `write`, `apply_patch`, `multiedit` to `edit`; `shell`, `run`, `execute` to
`bash`; `search` to `grep`; `ls` to `glob`), else from `kind` (`execute` to `bash`,
`search` to `grep`, `fetch` to `read`), else it leaves the update alone. It then strips a
leading `<name> `, `<raw name> `, or `<kind> ` from `title`, so `Read src/a.ts` becomes
`src/a.ts`. A title whose verb is not the tool name (`Run tests` under `execute`) keeps
its verb. The stored row carries the normalized form because `append_session_update`
writes the stamped item after normalization. Tests:
`a_tool_name_falls_back_to_the_kind`, `a_tool_name_alias_is_canonicalized`,
`a_human_title_keeps_its_verb_when_it_is_not_the_tool_name`,
`a_non_tool_update_is_unchanged`.

One inference: an update persisted before `f721cae` renders normalized after recovery,
so its `title` no longer matches what the harness sent. The code does this on purpose for
label consistency, and no test covers an old row.

### Docs still to update

[`AGENTS.md`](../../../AGENTS.md) is off-limits to this role. Two lines in its runtime web
UI bullet need a human edit. It says the Session tab reaches `/transcript` through a
fallback link, where `/transcript` is now an unlinked route with no page in this repo
pointing at it. It also says nothing about tool-label normalization, which is what makes
Flue and OpenCode rows read the same.

[`2026-10-27-runtime-web-ui-ux-fixes-design.md`](./2026-10-27-runtime-web-ui-ux-fixes-design.md)
carries the third-pass section and is current.
[`2026-09-13-opencode-acp-session-service-design.md`](./2026-09-13-opencode-acp-session-service-design.md)
now points at it from the `params.update` paragraph.

The earlier text in this file stays as written history. The Open questions entry ("Should
the fallback link be a small 'Plain transcript' affordance") and the `web-transcript`
fallback decision describe a link that `f721cae` removed.

## Docs pass for `f721cae` (commit `18e7284`)

`18e7284` is documentation only; it changed no behaviour.

Written in it: the "As built (f721cae)" section above, the pointer from the fallback
decision, and the `AGENTS.md` gap.

Written alongside it in `f3ef9ae`:

- `.slopkit/specs/chat-window-improvements/SPEC.md` (drops the `.stream-status` wrap
  rule, the transcript link, and the phone-breakpoint line that kept it)
- [`2026-10-27-runtime-web-ui-ux-fixes-design.md`](./2026-10-27-runtime-web-ui-ux-fixes-design.md)
  ("Third pass"; its "Keep the transcript app as is" decision still holds, because the app
  is unlinked, not deleted)
- [`2026-09-13-opencode-acp-session-service-design.md`](./2026-09-13-opencode-acp-session-service-design.md)
  (the `params.update` paragraph is no longer "as-is")

The "Third pass" section of the web-ui design doc said `Read src/a.ts` renders as
`read src/a.ts`. The bridge sets `name` to `read` and rewrites `title` to `src/a.ts`,
so that example described a label no row shows. `18e7284` left it in place; this pass
rewrote it.

No doc edit for the rest: `docs/superpowers/plans/2026-10-02-rig-chat-transcript.md` and
`docs/superpowers/plans/2026-10-27-runtime-web-ui-ux-fixes.md` are executed plans, and
`.slopkit/plans/tasks/runtime-session-page-mobile/plan.md` is a finished task plan. Their
`plain-transcript` and `stream-status` markup is what those plans built at the time;
rewriting it would describe a plan that never ran. The specs that own the current
behaviour carry the correction instead.
