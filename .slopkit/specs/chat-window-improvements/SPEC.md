# Session chat window: the runtime's half

Status: draft (kit::spec). Scope: the five chat-window complaints from the MR
brief. Reading both repos settled the ownership: the element (`slopkit/ui`) owns
the fixes. The runtime streams and replays correctly, so what is left here is the
contract tests plus a decision to make. A paste-ready spec for `slopkit/ui` sits
at the end of this file.

## Problem

Five complaints about the session page chat window:

1. user messages do not show up after reload — every prompt is gone, not only
   the last one
2. the minimap should work as a scrollbar — clicking it scrolls the window
3. the window should scroll to the bottom on each new message, with a small
   lock/unlock button at the bottom of the minimap
4. error messages should be separate from chat bubbles and clearly marked
5. thinking text does not stream — it waits until the whole round is done, and
   it is unclear whether message text behaves the same. Both should appear as
   they are produced, so a slow turn looks alive

The chat window is not this repo's code. `web.rs` renders
`<slopkit-chat id="pane-session">`, `CHAT_SCRIPT` calls
`chat.setSession({ baseUrl, sessionId, agent })` and
`chat.connect(acpChat({ url: "/v1/acp", sessionId }))`, and the element plus its
stylesheet come from `SLOPKIT_UI_BASE` (default `https://ui.slopkit.dev/`). The
runtime points at that host; it never serves or bundles those files.

### Verified causes (read in both repos)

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
- **Streaming.** The pipeline is live end to end on both sides:
  - The element applies every update as it arrives: `ChatV2.tsx` `handleUpdate`
    calls `setState` per update, `v2/session.ts` `applyUpdate` appends and merges
    adjacent thought/assistant chunks, and `transport/acp.ts` dispatches
    `session/update` immediately. Nothing waits for the prompt response.
  - The runtime forwards every frame as it arrives. ACP work:
    `acp_work.rs` `dispatch` calls the turn's callback per `session/update`
    notification. HTTP work: `harness_runner.rs` `read_ndjson_work` calls the
    callback per NDJSON frame.
  - The Flue layer maps each reasoning delta to an `agent_thought_chunk`
    (`layers/flue/server/src/acp-updates.mjs`), and Flue's streaming protocol
    documents `message-delta` for `text` and `reasoning` alike.
  - The one place rig itself holds text back is the argv harness runner:
    `default_spawn_harness` (`harness_runner.rs`) gives stdout to the Process
    frames as it arrives but produces no transcript update until the process
    exits, when `complete_session_turn` records the whole output as one
    `agent_message_chunk`. On that path neither thinking nor messages stream.
    No agent in this repo declares a run-mode `harness.json` today; the Flue
    layer writes service mode and the OpenCode layer is an ACP service.
  - A producer that emits a thought as one chunk at the end of its reasoning
    (OpenCode's ACP, or a provider that returns reasoning in a block) is outside
    both repos, and no relay change can split it.

## Solution

Ship the five fixes in `slopkit/ui`, drafted below as a paste-ready spec. Here,
pin the runtime side (replay and live fan-out) with tests, capture where a slow
turn's delay actually sits, and stop.

- The replay contract test: `session/load` on a session with two prompts
  delivers one `user_message_chunk` per prompt, in order, each before the
  assistant chunks of its own turn and carrying that turn's `_meta.turnId`; the
  same after a runtime restart. It is a guard, not a fix: the code is already
  right, and the element work depends on it staying right.
- The live fan-out test: a work service that emits one frame, then stalls, then
  settles, and an ACP subscriber that receives that frame's notification before
  the turn completes. This pins the runtime half of complaint 5, so a later
  change cannot quietly batch updates per turn.
- A recorded streaming verdict: drive one live turn and keep the evidence
  (service frames with timestamps, ACP notifications, the harness path from
  `services.json` or `harness.json`). It answers whether the delay the human saw
  is the producer, the runtime, or an argv harness, and only the argv case gets
  code here.
- No error-marker work. The runtime already marks failures with `_meta.error`,
  and the element reads the ACP stream, not log frames. The only log-frame
  consumer is the external plain-transcript app, reached through a fallback
  link, so `SessionPart`/`LogFrame` gain nothing.

## Delivery shape

- Size: tiny
- Shape: single-task — one `kit::task` MR
- Rationale: two contract tests plus a wire capture, and code only if the argv
  harness path turns out to be the buffer. If the human prefers, this spec is
  withdrawn instead and the work lives wholly in `slopkit/ui`; that is the next
  decision, not a second task.

## Acceptance

- Driving the runtime, a session with two prompts replays on a fresh
  `session/load` as one `user_message_chunk` per prompt in order, each before the
  assistant chunks of its own turn, with the turn's `_meta.turnId`. A fresh
  bridge restored from the store written by those turns produces the same
  sequence. Both are tests.
- A streamed frame reaches an ACP subscriber while its turn is still running: a
  stub work service that emits one update, sleeps, then settles, and an
  assertion on the notification received before the prompt response. Also a
  test.
- The MR carries the streaming verdict with its evidence: which harness path the
  captured session used, the timestamps of the service frames and of the ACP
  notifications, and where the delay sits. If an argv harness (`harness.json`
  run mode) is in play, the runtime emits the harness output as transcript
  updates while it runs rather than only on exit, and a test covers it.
- `cargo test --manifest-path runtime-rs/Cargo.toml`, `cargo clippy`, and
  `cargo fmt --check` pass.
- The MR records that the five fixes are `slopkit/ui` work, with the element
  spec linked.

## Implementation notes

- The assertions hang off the existing stamping path: `stamp_turn` merges into
  `_meta` rather than replacing it, so a stored user chunk keeps its `turnId` and
  `restore` replays it unchanged.
- Use a test that drives `/v1/acp` (`session/prompt` twice, then `session/load`)
  rather than reading bridge internals, so the assertion covers the wire shape
  the element consumes.
- For the streaming test, a stub `services.json` work service (or a stub HTTP
  server) is enough: it must emit its first frame, wait long enough to prove the
  notification is not held, then settle. Assert on the notification arriving
  before the response, not on wall-clock totals.
- The argv runner is the only candidate for a code change:
  `default_spawn_harness` + `pump_harness` currently collect all stdout for the
  transcript and hand it to `complete_session_turn` at exit. Any change there
  must keep stdin/stdout line buffering intact and keep `streamed_updates`
  honest, because `complete_session_turn` skips its collected copy when the
  harness streamed.
- No `web.rs` change, no page markup change, no Process tab change, no
  `?replay` query on the ACP transport. `session/load` is the contract.

## Testing

- Replay, over the wire: two `session/prompt` requests, then a fresh
  `session/load` on a second connection, asserting the notification order and
  the `_meta.turnId` of each user chunk. A second case restores the bridge from
  the store the same turns wrote.
- Live fan-out: a stub work service emits one update, waits, then settles; the
  subscriber must receive that update's notification before the prompt response.
- If the argv runner changes: a stub harness that prints a line, sleeps, then
  exits, with an assertion that the line reaches the transcript before the
  process ends.
- Keep assertions on the wire shape, not on bridge internals.

## Out of scope

- All five fixes themselves: minimap scrolling, the autoscroll lock, the user
  bubble on replay, error rendering, and the live text/thinking rendering in the
  element. That is `slopkit/ui`.
- Making a producer stream. If `opencode acp` or a model provider emits a
  thought as one block, that is theirs; the runtime relays what it is given.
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

Five defects on the Rig session page chat window, all in this package:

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
5. A thinking block looks dead until the round ends. The element already applies
   chunks as they arrive (`handleUpdate` calls `setState` per update, and
   adjacent thought chunks merge), so the fix is mainly to keep it that way
   under test and to make an empty running turn visibly busy. Rig relays every
   chunk it gets; a producer that emits a whole thought at the end is outside
   this repo, so the UI must not add a second wait of its own.

## Delivery shape

- Size: medium
- Shape: epic+tasks
- Rationale: the transcript model (replayed user text, error entries, live
  chunks while a turn runs) and the viewport behaviour (minimap scrubbing,
  autoscroll lock) are two independent ships; each is demonstrable on its own.
  Split into two tasks when the epic merges.

## Acceptance

- A history replayed as one `user_message_chunk` per prompt renders each prompt
  as its user bubble, in order, before that turn's agent entries. A live prompt
  still shows exactly once: the local echo and the arriving live chunk do not
  double.
- A thought or message chunk renders as soon as it is applied, while the turn is
  still running: a test drives one chunk into a running turn and asserts the text
  is in the DOM before any prompt result, and that the only path appending
  entries is the update handler.
- A running turn that has produced nothing yet shows a busy affordance, so a
  slow producer does not look like a dead window.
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
- Live chunks: keep applying updates per chunk. Do not batch updates, and do not
  defer entries until `finish()`; the busy affordance for an empty running turn
  is a separate small element state, not a reason to hold text back.
- Backwards compatibility is not required per repo policy: change the entry
  union and its tests rather than adding a parallel path.

## Testing

- `tests/v2-session.test.ts`: a replayed chunk fills `turn.text`; a live chunk
  after a local echo does not duplicate it; `_meta.error` yields an error entry.
- `tests/v2-minimap.test.ts`: pointer y to scroll fraction, clamped at both ends.
- An interaction test: a thought chunk applied to a running turn renders its
  text with no prompt result; click and drag move the transcript; the lock
  scrolls on append and stops when unlocked; the error entry renders with its
  label.
- `npm test` and `npm run typecheck` stay green.

## Out of scope

- The runtime and the Rig session page: the runtime replays the transcript and
  relays each streamed chunk correctly, and passes `sessionId`, `agent`, and
  `baseUrl`.
- Making the producer stream: if `opencode acp` or a model provider emits a
  thought as one block, that is theirs.
- Host-page CSS and shadow-DOM piercing; the element owns its look.
- The Context/Files/Git/Diff tabs and `src/transport`.
```
