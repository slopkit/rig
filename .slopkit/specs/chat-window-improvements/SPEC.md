# Session chat window: the runtime's half

Status: draft (kit::spec). Scope: the four chat-window complaints from the MR
brief. Reading both repos settled the ownership: the element (`slopkit/ui`) owns
all four fixes. The runtime is complete, so what is left here is the replay
contract test plus a decision to make. A paste-ready spec for `slopkit/ui` sits
at the end of this file.

## Problem

Four complaints about the session page chat window:

1. user messages do not show up after reload — every prompt is gone, not only
   the last one
2. the minimap should work as a scrollbar — clicking it scrolls the window
3. the window should scroll to the bottom on each new message, with a small
   lock/unlock button at the bottom of the minimap
4. error messages should be separate from chat bubbles and clearly marked

The chat window is not this repo's code. `web.rs` renders
`<slopkit-chat id="pane-session">`, `CHAT_SCRIPT` calls
`chat.setSession({ baseUrl, sessionId, agent })` and
`chat.connect(acpChat({ url: "/v1/acp", sessionId }))`, and the element plus its
stylesheet come from `SLOPKIT_UI_BASE` (default `https://ui.slopkit.dev/`). The
runtime points at that host; it never serves or bundles those files.

### Verified causes (reading `slopkit/ui`)

- **Reload.** The runtime is not at fault. `begin_session_turn` records the
  prompt as `user_message_chunk` (`rig-runtime-core/src/session_turn.rs`),
  `stamp_turn` stamps the turn id onto it, and `session/load` replays the whole
  transcript (`acp_transport.rs`). The element drops it:
  `packages/chat/src/v2/session.ts` `applyUpdate` returns early on
  `user_message_chunk`, a rule meant to stop the live local echo from
  duplicating, and `tests/v2-session.test.ts` pins that drop. A live prompt still
  shows because the composer sets `turn.text` locally (`startPrompt`,
  `flushQueue`) and `src/v2/Transcript.tsx` renders `turn.text` as the user
  bubble. On reload there is no local echo, so `turn.text` is never set and every
  turn renders without its prompt.
- **Minimap.** `src/v2/Minimap.tsx` renders one button per message with
  `onJump`; the track has no pointer handling and `.mm-window` is a passive
  indicator.
- **Autoscroll.** `src/v2/ChatV2.tsx` scrolls to the bottom once, on first open
  (`didInitialScroll`). Nothing follows new content, and there is no lock state
  or control.
- **Errors.** `_meta.error` (what the runtime sets on a failed turn's
  `agent_message_chunk`) is never read in `src/v2`; `ChatEntry` in
  `src/v2/types.ts` has no error kind, so a failure renders as an ordinary
  assistant message.

## Solution

Ship the four fixes in `slopkit/ui`, drafted below as a paste-ready spec. Here,
pin the runtime side of the reload with a test, and stop.

- The replay contract test: `session/load` on a session with two prompts
  delivers one `user_message_chunk` per prompt, in order, each before the
  assistant chunks of its own turn and carrying that turn's `_meta.turnId`; the
  same after a runtime restart. It is a guard, not a fix: the code is already
  right, and the element work depends on it staying right.
- No error-marker work. The runtime already marks failures with `_meta.error`,
  and the element reads the ACP stream, not log frames. The only log-frame
  consumer is the external plain-transcript app, reached through a fallback
  link, so `SessionPart`/`LogFrame` gain nothing.

## Delivery shape

- Size: tiny
- Shape: single-task — one `kit::task` MR, tests only
- Rationale: no production code changes in this repo. One test file pins the
  replay contract the element fix depends on. If the human prefers, this spec is
  withdrawn instead and the work lives wholly in `slopkit/ui`; that is the next
  decision, not a second task.

## Acceptance

- Driving the runtime, a session with two prompts replays on a fresh
  `session/load` as one `user_message_chunk` per prompt in order, each before the
  assistant chunks of its own turn, with the turn's `_meta.turnId`. A fresh
  bridge restored from the store written by those turns produces the same
  sequence. Both are tests.
- `cargo test --manifest-path runtime-rs/Cargo.toml`, `cargo clippy`, and
  `cargo fmt --check` pass.
- The MR records that the four fixes are `slopkit/ui` work, with the element
  spec linked.

## Implementation notes

- The assertions hang off the existing stamping path: `stamp_turn` merges into
  `_meta` rather than replacing it, so a stored user chunk keeps its `turnId` and
  `restore` replays it unchanged.
- Use a test that drives `/v1/acp` (`session/prompt` twice, then `session/load`)
  rather than reading bridge internals, so the assertion covers the wire shape
  the element consumes.
- No `web.rs` change, no page markup change, no Process tab change, no
  `?replay` query on the ACP transport. `session/load` is the contract.

## Out of scope

- All four fixes themselves: minimap scrolling, the autoscroll lock, the user
  bubble on replay, and error rendering. That is `slopkit/ui`.
- The Process tab, attach/shell, triggers, the plain-transcript app, and its
  renderer.
- A hand-edited runtime version bump: the default-branch `set-version` job owns
  it.

## Companion spec (paste into `slopkit/ui`)

This pipeline can only open MRs in this project, so the spec below has to be
filed in `slopkit/ui` by hand: create the branch, add it at
`.slopkit/specs/chat-window-improvements/SPEC.md`, label the MR `kit::spec` and
`status::draft`. The Agency roles are configured in that repo, so its own
scaffolder can take it from there.

Title: **Chat window interactions and replay fidelity**

```markdown
# Chat window interactions and replay fidelity

Status: draft (kit::spec). Scope: `packages/chat` — `<slopkit-chat>` (ChatV2),
as embedded by the SlopKit Rig session page.

## Problem

Four defects on the Rig session page chat window, all in this package:

1. Every prompt disappears after reload. `src/v2/session.ts` `applyUpdate`
   returns early on `user_message_chunk` (the rule that keeps the live local
   echo from duplicating), and `tests/v2-session.test.ts` pins it. A live prompt
   shows because the composer sets `turn.text` locally and
   `src/v2/Transcript.tsx` renders `turn.text` as the user bubble. Replayed
   history arrives as `user_message_chunk`, so after a reload `turn.text` is
   never set and no prompt renders. Rig replays those chunks in order, each
   carrying `_meta.turnId`.
2. The minimap is not a scrollbar. `src/v2/Minimap.tsx` renders one button per
   message with `onJump`; the track has no pointer handling and `.mm-window` is
   a passive indicator.
3. The window does not follow new messages. `src/v2/ChatV2.tsx` scrolls to the
   bottom once, on first open. Nothing scrolls on append, and there is no lock.
4. Errors render as agent bubbles. `_meta.error`, which Rig sets on a failed
   turn's `agent_message_chunk`, is never read in `src/v2`, and `ChatEntry` has
   no error kind.

## Delivery shape

- Size: medium
- Shape: epic+tasks
- Rationale: the transcript model (replayed user text, error entries) and the
  viewport behaviour (minimap scrubbing, autoscroll lock) are two independent
  ships; each is demonstrable on its own. Split into two tasks when the epic
  merges.

## Acceptance

- A history replayed as one `user_message_chunk` per prompt renders each prompt
  as its user bubble, in order, before that turn's agent entries. A live prompt
  still shows exactly once: the local echo and the arriving live chunk do not
  double.
- Clicking the minimap track scrolls the transcript to the matching position;
  dragging scrubs it; mark buttons still jump to their message; the window
  indicator tracks the transcript while dragging.
- With the lock engaged (default), appending a turn or an entry keeps the
  transcript at the bottom; unlocking leaves the viewport alone; the button sits
  at the bottom of the minimap and exposes its state to assistive technology.
- A chunk carrying `_meta.error` renders as an error block, distinct from a
  bubble, with its text and an accessible label. A normal assistant chunk is
  unchanged.
- `npm test` (vitest) and `npm run typecheck` pass in `packages/chat`.

## Implementation notes

- User echo: in `applyUpdate`, take `ensureTurn` for `turnIdOf(rec)` and fill
  `turn.text` from the chunk only when it is empty, ignoring it otherwise. That
  keeps the live echo from duplicating and gives replay its prompt. Update the
  existing test to assert both halves. Rig stamps the turn id on the user chunk
  live and on replay, so the turn is addressable either way.
- Minimap: add pointer handling to the track (pointerdown/pointermove with
  pointer capture, plus click) mapping pointer y to `scrollTop` through the same
  percentage the marks use. Keep per-mark buttons jumping to their message. Put
  the math in `src/v2/minimap.ts` so `tests/v2-minimap.test.ts` covers it.
- Autoscroll: hold the lock in ChatV2 state, default on, expose it on
  `ChatV2Handle`. While engaged, scroll to the bottom after new content; while
  not, leave the viewport alone. The control belongs to the element, not the
  host page. Do not auto-disengage on scroll: the brief asks for an explicit
  lock.
- Errors: extend `ChatEntry` with an `error` kind, set it from `_meta.error` in
  `entryFrom`, and render it as a distinct block with its own styles in
  `src/v2/styles.css`. The turn-level `error` state from `stopReason` stays as
  it is.
- Backwards compatibility is not required per repo policy: change the entry
  union and its tests rather than adding a parallel path.

## Testing

- `tests/v2-session.test.ts`: a replayed chunk fills `turn.text`; a live chunk
  after a local echo does not duplicate it; `_meta.error` yields an error entry.
- `tests/v2-minimap.test.ts`: pointer y to scroll fraction, clamped at both ends.
- An interaction test: click and drag move the transcript; the lock scrolls on
  append and stops when unlocked; the error entry renders with its label.
- `npm test` and `npm run typecheck` stay green.

## Out of scope

- The runtime and the Rig session page: the runtime replays the transcript
  correctly and passes `sessionId`, `agent`, and `baseUrl`.
- Host-page CSS and shadow-DOM piercing; the element owns its look.
- The Context/Files/Git/Diff tabs and `src/transport`.
```
