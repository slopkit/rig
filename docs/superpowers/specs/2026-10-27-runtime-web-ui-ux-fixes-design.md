# Design: runtime web UI fixes (sessions and start form)

**Status:** Implemented (2026-10-27)
**Date:** 2026-10-27
**Scope:** `runtime-rs/crates/rig-runtime/src/web.rs` (server-rendered pages, handlers, CSS, inline scripts)
**Related:** [`web.rs`](../../../runtime-rs/crates/rig-runtime/src/web.rs), root [`AGENTS.md`](../../../AGENTS.md)

## Problem

The runtime's own web UI at `/` and `/sessions/{name}` has defects that block the
main flow. The worst one is silent: the sessions page reloads itself every 15
seconds and throws away a half-written prompt. Several other defects either hide
a broken session or make the start form fail without explaining why.

The chat element inside the session page is also styled light while the page
around it is dark.

## How this was tested

- Built `rig-runtime` 0.4.151 from `main` and ran it against a scratch data dir.
- Served `viber-kit/public` on `:8080` for the `vk-*` components and the chat.
- Drove Chromium through `agent-browser` at 1280x900, 900x700, 390x844, and
  320x568.
- Sessions used the `echo` agent so turns, tool rows, and the Process tab were
  real.

The scratch data dir had sessions seeded in `creating`, `idle`, `failed`, and
`archived` states. One agent was set to a registry image ref
(`https://repo.slopkit.dev/agents/agency-developer@b0355d96`) to cover the
common case.

## Findings

| ID | Severity | Finding |
|---|---|---|
| UI-1 | P0 | The sessions page reloads every 15 s and wipes the start form |
| UI-2 | P2 | A creating session page reloads every 15 s and drops chat input |
| UI-3 | P1 | Typing an image ref then pressing Start submits an empty agent |
| UI-4 | P1 | Failed sessions disappear from the sessions list |
| UI-5 | P1 | A session stuck in `creating` has no Stop action |
| UI-6 | P1 | An agent string containing `</script>` runs arbitrary JavaScript |
| UI-7 | P1 | Agents given as image refs get a broken avatar |
| UI-8 | P2 | The chat renders light while the page is dark |
| UI-9 | P2 | The picked-agent face is drawn on top of the combobox text |
| UI-10 | P2 | `failed` and `archived` statuses use the healthy green chip |
| UI-11 | P2 | A missing token disables the start form with no explanation |
| UI-12 | P2 | No Stop on the session page; no confirmation on the list |
| UI-13 | P3 | The session name is not a link and the action says Logs |
| UI-14 | P2 | Form errors are plain-text pages with no way back |
| UI-15 | P2 | Dead sessions keep an active message composer |
| UI-16 | P3 | The Agent label is not associated with the combobox |
| UI-17 | P3 | The stat labelled Agents counts sessions, not agents |

### UI-1: the sessions page reloads and wipes the start form

`document_head("SlopKit Rig runtime", true, "")` adds
`<meta http-equiv="refresh" content="15">` on `/`. That is a full document
reload. It clears the Prompt and Environment textareas, the picked agent, an
open Settings modal, and scroll position.

Reproduction: type `half written prompt`, wait 16 seconds, read the textarea.
It is empty.

This breaks the main flow. Composing an environment block with a token takes
longer than 15 seconds on a phone.

### UI-2: a creating session page reloads and drops chat input

`render_detail_page` sets the same refresh meta while `status == "creating"`.
The page already polls `GET /v1/sessions/{id}` every 5 seconds and repaints the
status chip. The reload is redundant, and it reconnects the ACP websocket and
drops anything typed into the composer.

### UI-3: a typed image ref is lost on submit

The start form's submit handler only commits typed text when the combobox still
has its `open` attribute:

```js
const typed = agentCombo?.shadowRoot?.querySelector("input")?.value?.trim();
if (typed && agentCombo?.hasAttribute("open")) commitTyped(typed);
```

Pressing Start fires `mousedown` first. The document-level mousedown handler
closes the dropdown. By the time `submit` runs, `open` is false, the typed value
is ignored, and the hidden `agent` input is empty.

The server answers with a bare `image name is empty` text page. The `required`
attribute on the hidden input does not help because constraint validation skips
`type="hidden"`.

Reproduction: open the dropdown, type `echo@latest`, click Start. URL becomes
`/sessions` with the plain text error.

### UI-4: failed sessions disappear

`summary` lists only `running`, `idle`, `creating`, and optionally `archived`.
A session that settles as `failed` vanishes from the only page that lists
sessions. Its error is reachable only through a URL the user may not have kept.

A failed row should stay visible, show the error, and carry a red chip.

### UI-5: a stuck creating session cannot be stopped

`summary_view` sets `can_stop` only for `running` and `idle`. A session that
never finishes creating (a stuck pull, a broken backend) has only a Logs link.
One seeded row had been `creating` for 443 hours.

`SessionRegistry::stop` already calls `backend.stop`, so cancelling a creating
session is supported by the runtime.

### UI-6: agent string can inject script

`chat_script` embeds the agent in an inline module:

```rust
let agent = serde_json::to_string(&view.agent).unwrap_or_else(|_| "\"\"".into());
```

`serde_json` escapes quotes and control characters, not `<`. An agent value of
`echo</script><script>window.__pwned=1</script>` closes the script block and
runs on page load. This was reproduced in the browser; `window.__pwned` was 1.

Creating a session needs the runtime token, but session tokens, webhooks, and
`RIG_DEFAULT_AGENT` can also put an arbitrary agent string into a record.
The fix is the same `<` escaping the agent-options JSON already uses.

### UI-7: broken avatar for image refs

`avatar_src` falls back to `/avatars/{agent}.svg`. For an agent such as
`https://repo.slopkit.dev/agents/agency-developer@b0355d96`, the slashes make
the URL miss the single-segment `/avatars/{file}` route, and the row shows the
browser's broken-image icon with the session name.

Separately, the session page derives its avatar from the session name:

```rust
fn avatar_from(view: &SessionDetailView) -> String {
    format!("/avatars/{}.svg", esc(&view.name))
}
```

So the same session shows one avatar in the list (agent seed) and a different
one on its page (session-name seed). A custom `avatarUrl` on the record is also
ignored on the detail page.

### UI-8: light chat on a dark page

`document_head` sets `data-vk-theme="dark"` on `<html>`, and the page CSS uses a
dark palette. `<slopkit-chat>` has its own theme attribute and defaults to
`light` (`ChatV2.tsx`: `themeProp ?? saved.theme ?? "light"`). The page never
sets it, so the transcript, Context, Files, Git, and Diff panes are white.

### UI-9: the picked-agent face double-renders text

The `.agent-picker-face` is an absolute overlay on top of the combobox input.
With an agent picked, the input still paints its selected label underneath the
face's own name and tag. The result is two overlapping copies of the name.
Seen on both desktop and 390 px.

### UI-10: failed and archived chips are green

`session_row` and `render_detail_page` only vary the chip for `creating`
(amber). Every other status, including `failed` and `archived`, gets the green
healthy chip. The detail page's JS poll also only toggles `chip-creating`, so a
session that fails while you watch keeps the green chip.

### UI-11: no explanation when the token is missing

With no token (or an invalid one), every start-form control is disabled. The
only clue is the Settings modal text, and that modal is closed unless the token
is present but invalid. A first-time user sees a dead form and no reason.

### UI-12: stopping is hidden or instant

The session page has no Stop action. The list has one, with no confirmation, so
one tap on a phone kills a running session. Moving Stop onto the session page
without a confirm would repeat that.

### UI-13: the row is hard to open

Only the small Logs button links to the session page. The session name and
avatar are not links. The label Logs undersells a page that is a chat, a process
log, and a transcript.

### UI-14: form errors are plain text

`create_from_form`, `prompt`, `stop`, and `detail` return `text/plain` strings
with no navigation. A bad environment line shows
`environment line 2 is not KEY=value: "BROKEN line"` on a blank page.

### UI-15: dead sessions keep a composer

For `failed`, `stopped`, and `archived` sessions the chat is mounted in normal
mode. The composer accepts text, but the ACP turn cannot succeed. The failed
page also says `Streaming live.` for the log socket, which reads as if the
session works.

### UI-16: the Agent label is not associated

The visible `<label for="start-agent-combo">` does not label an internal input
in a shadow root, and `vk-combobox` is not a form-associated custom element.
Assistive tech announces the combobox as `Filter or paste an image` (the
placeholder) rather than Agent.

### UI-17: the Agents stat counts sessions

`vk-stat title="Agents" value="{sessions.len()}"` counts session rows. With
archived rows hidden the number is neither agents nor all sessions.

## Decisions

- **Poll the list, do not reload the page.** Every 5 seconds, fetch the same URL
  and replace only `#session-list` and `#stats-row`. The form, modal, focus, and
  scroll survive. Skip the poll while the document is hidden.
- **Keep the Start button out of the agent list's overlay.** The button sits in
  the form header, so an open dropdown cannot swallow the click that was meant
  to submit.
- **Remove the refresh meta from both pages.** The session page already polls
  its status. Reload once only when a creating session settles as failed, so the
  error line appears.
- **Show failed sessions in the default list.** Keep `stopped` and `recycled`
  hidden; they are terminal cleanup states with no actions in this UI.
- **Allow Stop while creating** on both the list and the session page, with a
  native confirm.
- **One avatar helper** parses image refs to the agent name, percent-encodes the
  route segment, and is used by both pages. Custom `avatarUrl` wins on both.
- **Embed script data with `<` escaped.** One helper for every inline JSON
  value.
- **Set the chat to dark** because the page is dark. The chat's own toggle still
  works for the session.
- **Keep the transcript app as is.** Its source is only a built `dist` in this
  repo, so a header and back link are out of scope for this pass.

## Non-goals

- Reworking `@slopkit/chat` internals (toolbar density, tabs, minimap). Only the
  theme attribute and the readonly flag are set from the runtime page.
- The `/transcript` single-page app. It is served from `runtime/web-transcript/dist`
  and has no source in this repo.
- The local stack's bubblewrap overlay failure. A session fails when the host
  `bwrap` or the filesystem cannot mount the per-session overlay. That is an
  environment issue and is unrelated to these pages.

## Risks

- Replacing list rows while the user is aiming at a Stop button can move the
  target. Rows are replaced only when their HTML actually changed, and the poll
  interval is 5 seconds.
- `:has()` and `::part()` are required for the picker text fix. Chromium 105,
  Safari 15.4, and Firefox 121 already ship both. The UI already relies on
  `::part()`.
- `confirm()` blocks the page. It is one line and matches the destructive
  action; a custom dialog can replace it later if it feels heavy.

## Acceptance

- Fill the start form, wait 30 seconds, values survive.
- Type an image ref, press Start, and the session is created from that ref or an
  inline error appears. No bare text page.
- Open a page whose agent is an image ref; the avatar matches the list avatar
  and renders.
- The chat is dark on first load.
- A failed session is listed with its error and a red chip, is stoppable while
  creating, and its composer is readonly.
- An agent value containing `</script>` does not execute.
- Layouts at 390 and 320 px keep working: no horizontal overflow, controls
  reachable, start form usable.

## As built (967803a)

The fixes landed as 17 commits on `main`, one per finding. `967803a` is
`chore(release): 0.4.152 [skip ci]`: `set-version` raised the patch version
because the code push touched the `.rig-code-paths` anchor, and the diff is
`VERSION`, `package.json`, and `client/package.json` only. Nothing in this
section is caused by that bump. A later commit, `6fc130f`, flipped this
document's status to Implemented and recorded the page rules in
[`AGENTS.md`](../../../AGENTS.md), which this role does not edit.

What the code does now, file by file, in
[`web.rs`](../../../runtime-rs/crates/rig-runtime/src/web.rs):

- **No document reload.** `document_head(title, extra_css)` no longer takes a
  refresh argument and emits no `<meta http-equiv="refresh">`. `/` replaces
  only the rows and the stats by `setInterval(refreshSessions, REFRESH_MS)`.
  A session page reloads once when a poll sees any transition to a terminal
  status (`failed`, `stopped`, `archived`, `recycled`) so the server can render
  the error line, hide Stop, and set `readonly`; the guard is `lastStatus`, not
  the initial `creating` status.
- **Failed sessions stay listed.** `listed()` admits `running`, `idle`,
  `creating`, and `failed`; `archived` only with the archived toggle;
  `stopped` and `recycled` never. The reason comes from `SessionSummaryView.error`,
  rendered only when present.
- **One avatar source.** `avatar_href(agent, avatar_url)` returns the record's
  custom URL when it is `http(s)` or root-relative, otherwise
  `/avatars/{avatar_seed(agent)}.svg`. `avatar_seed` parses the agent as an
  image ref and keeps its name, so an image ref and a bare name give the same
  face. The list row and the detail page both call `avatar_src(session)`.
- **Read-only composer for dead sessions.** `render_detail_page` adds `readonly`
  to the chat element when the status is not live, and passes `theme="dark"`
  so the element matches the `<html data-vk-theme="dark">` page. Tests:
  `a_dead_session_has_a_readonly_chat`.
- **Stop is on both pages and asks first.** `page_scripts` binds every
  `form.stop-form` submit to `window.confirm("Stop this session?")` and calls
  `preventDefault` on a decline; `stop_form` is rendered on the list rows and
  the detail page only when the token is valid. An anonymous visitor sees no
  Stop button and cannot reach the bare `401 unauthorized` body.
- **Missing token is explained.** When `token_state` is not `valid`, the start
  form renders `<p class="start-hint">Set an API token in Settings …</p>` with
  a `data-open-settings` button that opens the same modal as the nav link. The
  session detail page explains it the same way: `render_detail_page` then
  renders `<p class="session-auth-hint">Set an API token in Settings to open
  the chat and stream logs.</p>` below the chrome, also with a
  `data-open-settings` button. The page keeps polling the status chip; only
  the log socket waits for a token, because `process_script` guards its
  `connect()` with `__VALID__` after the `setInterval` is registered. A valid
  token renders no banner. The page has no separate `#stream-status` line in
  either case (third pass). Test:
  `an_anonymous_session_page_explains_the_token`.
- **Start sits beside the heading.** The submit lives in `.start-head`, outside
  the field grid and the combobox popover. The typed ref survives because the
  page keeps `typedAgent` and falls back to it on submit.
- **Status chips.** `failed` and `archived` no longer share the healthy green
  chip, and the detail page's status poll repaints the chip beyond `creating`.
- **Inline data is escaped.** `json_for_script` serializes the value and then
  replaces every `<` with `\u003c`; `chat_script` and `process_script` route
  `__AGENT__`, `__SESSION_ID__`, `__STATUS__`, and `__LOGS_WS__` through it.
  The avatar rules are covered by `an_image_ref_uses_the_agent_name_for_its_avatar`
  and `a_custom_avatar_wins_on_every_page`.

Not covered by a test in this repo: the picker's `:has()` / `::part()` rules
and the `window.confirm` prompt. The plan records that the headless browser
auto-accepts dialogs, so the prompt was checked by reading the handler, not by
observing it.

### Error pages keep the Settings modal (a0559a8)

`a0559a8` fixes one gap in the same family. `render_error_page` rendered the
navbar, which carries the `data-open-settings` button, but not the
`settings_panel` element and not `page_scripts`. The click handler had nothing
to open, so the button did nothing on any page that reported a failure.

The error page now takes `token_state` and renders both. Every call site passes
`token_state(&state, &headers)`, so the panel text matches the page that
produced the error: "Token saved.", "Token is invalid.", or "Enter an API
token to start and stop agents." An invalid token opens the modal on load, the
same way the sessions page does, and saving posts to `/settings/token`.

`set_token` ignores the submitted value for navigation: it takes the path out
of the `Referer` header (which browsers send as an absolute URL) and redirects
there only when the path starts with `/sessions/`, otherwise to `/`. A browser
that sends no `Referer` lands on `/` too.

What the modal can do on an error page is bounded by the routes:

- `GET /sessions/{name}` has no token check, so a not-found page is reachable
  without a token. With a missing token the modal opens on a click; with an
  invalid one it opens on load.
- `POST /sessions`, `POST /sessions/{name}/prompt`, and
  `POST /sessions/{name}/stop` answer a bad token with a bare
  `401 unauthorized` body before any page renders, so the modal never appears
  on a bad-token form submit. It appears on the branches that run after
  `token_ok` passes: an `env` line that is not `KEY=value` and a rejected
  create (`400`), an empty prompt (`400`), a prompt to a session that is not
  live (`409`), a prompt to an unresolvable name (`404`), and a stop that fails
  (`404`).
- A spent `login` ticket renders the "Login link expired" HTML page, not a bare
  `401 invalid login ticket` body.

`an_error_page_keeps_the_navigation` asserts `id="settings"` on the rendered
page. Nothing in it exercises the open-on-load case or the click, so those
follow from reading `page_scripts` and `settings_panel`, not from a test.

### Second audit (production 0.4.153)

A second pass against production and the local stack found ten more issues:

- An `idle` or `running` session that failed updated the chip but left the old
  error line, Stop, and usable composer. The page now reloads on any terminal
  transition.
- Stop was rendered to anonymous visitors, and clicking it landed on a bare
  `401 unauthorized` page. Stop is now rendered only for a valid token.
- Active sessions sat below every failed row. The list sorts `creating` and
  `running` first, then `idle`, `failed`, `archived`.
- New process frames yanked a scrolled-up log to the bottom. The pane now
  follows the tail only when it was already at the bottom.
- The 5 s list poll replaced rows while a keyboard user had focus inside the
  list. It now skips the swap when focus is inside `#session-list`.
- A session name with no break points (`a…a`) made the page 769 px wide at
  320 px. Session names and the detail title wrap anywhere.
- Saving the token from a session page sent the browser to `/` because
  `Referer` is absolute. `referrer_path` takes the path and returns to the
  session.
- HTML had no cache headers, so a browser could keep an old page across a
  deploy. `no_store_html` adds `Cache-Control: no-store` to every `text/html`
  response.
- A spent login ticket returned bare text. It now renders a page with a way
  back.
- An anonymous session page showed an empty chat and a `Process log error`
  line. It now shows one banner that explains the token, hides Stop, and skips
  opening the log socket until a token is present.

Still open after this pass: the chat's host-only `Pick element` and
`Screenshot region` buttons do nothing on the runtime page, `/transcript` is a
dead end with no back link and no source in this repo (it is no longer linked),
failed sessions accumulate with no dismiss action, and the underlying session
failures shown in the list include bwrap store-mount errors and a double-encoded
clone URL.

### Third pass (cleanup and tool labels)

- The session page no longer renders the "Plain transcript" link or the
  "Process log streaming." line. The log socket still runs; the no-token case is
  covered by the single auth banner.
- The ACP bridge normalizes tool labels before they are stored or replayed. The
  row name comes from the tool `kind` or an alias (`execute` to `bash`,
  `search` to `grep`, `read_file` to `read`), and a leading verb is removed from
  a human title, so `{ name: "read", title: "Read src/a.ts" }` reaches the chat as
  `name: "read"`, `title: "src/a.ts"` on both Flue and OpenCode. The full alias
  table and the tests are in
  [`2026-10-02-rig-chat-transcript-design.md`](./2026-10-02-rig-chat-transcript-design.md)
  ("As built (f721cae)").

### Cross-references this work changes

- [`2026-10-05-session-lifecycle-archive-recycle-gc-design.md`](./2026-10-05-session-lifecycle-archive-recycle-gc-design.md)
  describes the website summary filter. Read its line 154 with this document:
  the default set is now `running | idle | creating | failed`, not the three
  statuses it lists, and `?archived=1` is a toggle: `render_summary_page`
  renders "Hide archived" (`href="/"`) while the param is set and "Show
  archived" (`href="/?archived=1"`) while it is not. The link sits in the hero
  under the lede, and `SUMMARY_REFRESH_SCRIPT` refetches `location.href` and
  replaces only `stats-row` and `session-list`, so a poll never re-renders the
  toggle. Switching it is a navigation; the answered page carries the other
  variant. The detail chip also separates `failed` and `archived` from the
  healthy green.
- `AGENTS.md` is an agent instruction file, so this role leaves it alone. Its
  "Learned User Preferences" entry for the web UI (5 s poll, `.start-head`,
  `typedAgent`, avatar derivation, confirm on Stop, read-only composer) is
  accurate as of `6fc130f` and needs no change. It does not mention the error
  page, and the Settings modal being reachable there is a consequence of the
  existing rules, not a new one.
- `README.md` documents the CLI and the shell/attach flow, not the browser
  pages, so it has no target for this work.

### Fourth pass (queue, header, files)

The page and the chat element changed together in this pass. The page is in this
repo; the element changes (`chat.connect(acp)`, replayed user chunks, the
composer popover, the Files preview) are in `slopkit/ui` on
`fix/chat-queue-files`.

- The runtime now hands the whole ACP client to `slopkit-chat`, not only its
  source. The element owns `session/prompt` and finishes the optimistic turn
  when the response lands. The response's `_meta.turnId` rekeys that turn, so
  live chunks and the queue agree on which turn is running. This is what makes
  the queue drain when the agent stops. Replayed user chunks no longer vanish:
  a named historical turn is created `done`, and a live chunk adopts the echo
  only when it repeats the prompt just sent.
- The session header lost the breadcrumb and the raw id/uptime/image row. The
  avatar and session name are centered; the Session/Process tabs and Stop sit
  on the right. Context -> Session now carries the raw id, uptime, and image
  reference. Stop is offered for `failed` sessions too, which is how a failed
  turn's process is cleaned up.
- The page passes `flush` to the chat: the chat's own title is hidden, its
  stream/turn/composer gutters are removed, and the stage is edge-to-edge. The
  session page no longer adds a padding box around the element.
- A stale catalog avatar (the operator's `mycroft.png` returns 404) falls back
  once to the generated `/avatars/<seed>.svg`. A capture listener covers rows
  the 5 s poll replaces.
- The Files tab browses the virtual agent root `/`: `GET /files?root=1` merges
  the materialized home at `home/agent` with the workdir at
  `home/agent/workdir` and answers `{ files, truncated }`, stopping at
  `MAX_SESSION_PATHS` (20 000). `GET /file?path=...` returns
  `{ path, content, binary, truncated, size }`, reads at most 512 KiB, and
  empties `content` when the file is binary. Both reject paths outside those
  roots, symlink escapes, `.git`, `.ssh`, `.gnupg`, `.aws`, `.netrc`,
  `.git-credentials`, `copies.json`, and `.sock` files. The tab itself is in
  `slopkit/ui`; the runtime page renders only Session and Process, and loads
  the listing on demand.
- The composer hint moved into a 1 s hover/focus popover on the send button.
  It is fixed-positioned so the composer's own scroll box cannot clip it.

Still open: the host-only pick/screenshot buttons, `/transcript` with no source,
and failed sessions that accumulate until someone presses the new Stop button.

### Fifth pass (shared chrome, split page modules)

Two refactors landed after the fourth pass. Neither changes a route, a status
code, a page's text, or a script body. `9dbe733` is
`chore(release): 0.4.205 [skip ci]`: `set-version` raised the patch version
because the code push touched the `.rig-code-paths` anchor, so its diff is
`VERSION`, `package.json`, and `client/package.json` only.

**`web.rs` is now a directory (`7c0d081`).** The 3101-line
[`web.rs`](../../../runtime-rs/crates/rig-runtime/src/web.rs) became
`runtime-rs/crates/rig-runtime/src/web/`:

| File | Holds |
|---|---|
| `mod.rs` | router, middleware, handlers, view types, shared helpers, and the whole `mod tests` |
| `shell.rs` | page CSS, `page_document` (the one document skeleton), `document_head`, the site bar, the settings modal, the shared page script, the Stop form |
| `page_summary.rs`, `page_detail.rs`, `page_agent.rs`, `page_error.rs` | one page's markup each; `connect_editor_modal` moved with the detail page, its only caller |
| `script_chat.rs`, `script_process.rs`, `script_start_agent.rs`, `script_summary_refresh.rs` | the four embedded script bodies |

Every line of the old file belongs to exactly one module and the moved text is
byte for byte; the only added lines are module doc comments, module declarations,
and the `use` statements the new boundaries need. Items widen to `pub(super)`
only where a sibling module or the test module reads across the boundary. The
tests stayed in `web/mod.rs` as one module, so every test keeps its fully
qualified name, its body, and its order, and reaches the moved shell and page
items through four added `use` lines.

Stale detail from earlier sections: the file paths at the top of this document
and in `2026-10-05-session-lifecycle-archive-recycle-gc-design.md` (line numbers
`web.rs:114-135`, `web.rs:248-260`, `web.rs:331-345`) were already historical
anchors and are now directory paths. `render_summary_page`,
`SUMMARY_REFRESH_SCRIPT`, and `render_detail_page` are the same functions under
those new paths.

**One escaper, one token block, one pair of marks (`668db77`, merge `94c3b4a`).**
Both page families had drifted copies of the same chrome. `rig_core::core::html`
in `runtime-rs/crates/rig-core/src/core/html.rs` now owns them, and both callers
delete their copies:

- `esc` delegates to `html_escape::encode_quoted_attribute`, so `'` renders as
  `&#x27;` on an artifact card as well as on a session page. The
  `encode_text` (leaves `"`) and `encode_safe` (escapes `/`) variants were the
  wrong neighbours and are not used.
- `CHROME_CSS` is the `:root` token block plus the reset, `--vk-navbar-max-width`
  included. `style_block(page_css)` emits it before the page's own rules, which
  is the order the detail page's `html` override depends on.
- `MARK_RIG` and `MARK_SLOPKIT` keep their artwork and take their gradient stops
  from one pair of brand hexes, written once through a `brand_assets!` macro
  because a `const` cannot interpolate into another `&'static str`.

Removed in the same commit: `web::esc`, `RIG_MARK`, and the `:root` block from
the runtime `web` module; `escape_html`, the forwarding `esc`, `SK_MARK`,
`RIG_LIME` / `RIG_LIME_DEEP`, and the `rig_lime()` / `rig_lime_deep()`
accessors from `rig-cli/src/registry/card_html.rs`. Rendered pages are
byte-identical to before except the card's `&#39;` becoming `&#x27;` and the
moved token block. No test asserts the old card escape, and nothing under
`docs/` quoted it.

### Sixth pass (one document head, one site header)

The fifth pass moved the escaper, the token block, and both marks into
`rig_core::core::html`; this pass adds the two builders it left behind. The
branch carried three commits (`c6926fb`, review fixes `1ebe952` and
`19d10deb`; merge `cf0cb7c`, MR !66). The runtime's four pages and the
artifact cards now emit the same head skeleton, the same font links, the same
import-map encoding, and brand markup from one builder, so a font link, a
preconnect, the stylesheet href pattern, the Sessions link, or the Settings
button is one edit in
[`html.rs`](../../../runtime-rs/crates/rig-core/src/core/html.rs).

**The base is a variant, not a flag.** `UiBase::Static(base)` is a published
card: the stylesheet href and the import-map prefix, nothing else.
`UiBase::Kit(base)` is a runtime page: the same base plus the three hooks
(`data-kit-base`, the `slopkit-ui-base` meta,
`globalThis.__SLOPKIT_UI_BASE__`). A boolean beside the base would let the
two disagree, and a card carrying the hooks would stop being a published
page.

**`Head` holds the title, the base, the page CSS, and the modules, and stops
at `</head>`.** The bodies differ — the detail page puts
`class="session-page"` on `<body>` and the agent page `class="agent-page"`,
a card wraps it in `page-shell` and adds a module script — so the builder
emits neither. `modules` is an ordered slice of pairs, not a map: the
runtime's three entries are nested prefixes and the browser resolves the
longest match first. `extra_head` waits for its first caller, because no page
in either family injects head markup today.

**The title is escaped inside the builder**, so callers pass the raw name. A
caller that escapes first renders `&amp;#x27;` and the page still loads, which
is why only a rendered-page assertion catches that boundary being crossed twice.

**`script_json` is the one inline-script encoder.** It is `serde_json` plus `<`
written as `\u003c`. The runtime carried that function twice under two names,
`script_literal` and `json_for_script`; both are gone, and
`page_detail.rs` / `page_agent.rs` call the shared one.

**The header shape is the value.** `Header::SiteBar { current, slots }` is the
runtime's `vk-navbar`; `Header::Card { tagline, home }` is the published
`site-header` whose brand links home. Normalizing them would change one family's
markup. `NavItem` replaces the bare string: only the session list is a nav item,
so the list, error, and agent pages pass `Some(NavItem::Sessions)` and mark
nothing else. The detail page used to pass `"session"`, a name that matched no
item and marked nothing; it now passes `None` and renders the same markup. The
session page's tabs and Stop still ride in `slots`, the mobile menu.

**The callers map their inputs.** `web/shell.rs` keeps
`document_head(title, extra_css)` and `site_navbar(...)` and delegates; a new
`document_head_from(base, title, extra_css)` takes the base as an argument so a
test can hand the head a value the process environment cannot.
`card_html::page` passes `UiBase::Static(UI_BASE)` with
`UI_BASE = "https://ui.slopkit.dev/"` and one map entry, and its
`site_header` calls `Header::Card`.

**Nothing differs for a plain base; one value reaches a `<script>` hardened.**
A `https://…` base renders byte for byte what it rendered before, and two
tests pin that: `the_runtime_head_is_pinned_byte_for_byte` and
`the_card_head_is_pinned_byte_for_byte` compare the whole head with the token
block replaced by `<CSS>`. The edges are where the inputs stop being plain.
The runtime import map now encodes each entry, so a `SLOPKIT_UI_BASE`
containing `"` yields JSON the browser parses instead of a map that never
loaded. And `globalThis.__SLOPKIT_UI_BASE__` now goes through `script_json`,
where the old code pasted `serde_json::to_string(&base)` into the script raw;
`kit_base_from` only checks the scheme, so a base containing `</script>`
closed the element. Writing `<` as `\u003c` is what stops it. No page text,
route, status code, CSS rule, or script body moved.

**The tests live beside the callers.**
`every_runtime_page_carries_the_kit_hooks_and_the_three_modules`
(`web/mod.rs`) renders the error, list, detail, and agent pages and requires all
three hooks and the three-entry map on each.
`a_card_head_is_the_shared_head_and_carries_no_runtime_hooks` (`card_html.rs`)
renders a card and requires none of them. The title checks are
`the_head_escapes_the_title_once` and
`a_name_with_a_quote_and_a_bracket_is_escaped_once_in_the_title`; the base
checks are `a_base_with_a_quote_still_yields_a_parseable_import_map` and
`a_base_with_a_quote_cannot_close_the_import_map`.

### Seventh pass: one document skeleton, one rejection body

The sixth pass left the document open. `Head` stops at `</head>`, so each page
closed the document itself. Three of the four copied the same wrapper, and the
agent page put `document_head` output inside a second `<!doctype html><html>
<head>`. That nested a whole document in its own `<head>`, and browsers merged
the two quietly instead of failing. The janitor branch pinned the skeleton and
split the rejection bodies out.

**`page_document(Page { … })` is the only place the document opens and closes.**
It emits the head, `<body>` with the page's class, the site bar, the
page's own body, the settings dialog, and the page scripts. A page module
supplies what differs and nothing else, so a fifth page cannot invent a second
skeleton.

**`body_class` is `&'static str`.** `page_document` writes it into a
`<body class="…">` attribute unescaped, so only a page-module literal belongs
there, never a session name or anything else a request supplies. The type is
the guard: a `&str` from a request no longer compiles.

**The page test counts, not just contains.**
`every_runtime_page_carries_the_kit_hooks_and_the_three_modules` already
rendered all four pages, but `contains` cannot see a doubled skeleton, which is
why the agent page shipped one. It now asserts the page opens with
`<!DOCTYPE html>` and that `<!DOCTYPE html>`, `<html`, `<head>`, and `</html>`
each appear exactly once.

**Rejection text is wire, and `reject.rs` is its one definition.**
`unauthorized()` (`401`, `unauthorized\n`) and `session_not_found()` (`404`,
`session not found\n`) replace the literals the auth middleware, the WebSocket
routes, the webhook ingress, and the page POST routes each carried. All three
`401` causes (no credential, a rejected credential, a missing scope) answer the
same body, because which one failed is not the caller's business.
`rig attach` keys its own error text off those bytes
(`connect_error_message` matches `401`/`unauthorized`; see
[`2026-10-31-editor-acp-proxy-design.md`](./2026-10-31-editor-acp-proxy-design.md)),
so a reworded body would change a user-facing message. The module's test
`each_rejection_keeps_the_bytes_the_client_keys_off` pins status and body of
both helpers, which makes the module doc a contract instead of a comment.

### Docs still to update

- `AGENTS.md`: its "Learned User Preferences" web-UI entry is still accurate and
  names no file. If a later edit needs a path, the pages are
  `runtime-rs/crates/rig-runtime/src/web/` (`mod.rs`, `shell.rs`,
  `page_*.rs`, `script_*.rs`) and the shared chrome is
  `runtime-rs/crates/rig-core/src/core/html.rs`, which since the sixth pass also
  owns the document head and the site header. This role does not edit that
  file.
