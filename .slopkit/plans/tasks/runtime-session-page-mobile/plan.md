---
title: Mobile pass on the runtime session pages, with replay and live fan-out contract tests
status: "status::draft"
kind: task
spec: chat-window-improvements
source_mr_iid: 31
split_from_mr_iid: 31
---
# Task: Mobile pass on the runtime session pages, with replay and live fan-out contract tests

Read `.slopkit/specs/chat-window-improvements/SPEC.md` first. It holds the verified causes, the acceptance list, and the mobile implementation notes. This task is the whole runtime half of that spec as one shippable change: one CSS pass over the runtime web pages plus the tests that pin it, and the two contract tests that ride along because they live in the same crate. The chat element's own six fixes are `slopkit/ui` work and do not belong here.

## Goal

At phone widths the runtime session page is usable: the chat composer is visible, nothing scrolls sideways, the sessions list rows stop cramming their action buttons under the avatar, and the chrome stops eating the screen. The runtime's half of the two chat complaints that are not the element's — replay after reload and text/thinking arriving while a turn runs — is pinned by tests, and the MR carries the evidence for where a slow turn's delay actually sits.

## Steps

1. **Mobile pass in `runtime-rs/crates/rig-runtime/src/web.rs`.**
   - `DETAIL_CSS`: `body.session-page` takes `height: 100dvh` with a `100vh` fallback, keeping `overflow: hidden` and the stage's `min-height: 0` so the chat pane still fills it.
   - Add a `max-width: 640px` block: compact `.session-chrome` padding; hide `.session-chrome vk-breadcrumb`, the `.session-meta` extras and `.image-ref`; let `.stream-status` wrap (`white-space: normal`); give `.tab-btn` and `.process-chip` a touch-sized min-height.
   - `CSS`: below 768px put `.catalog-aside` on its own row (`grid-column: 1 / -1`), start-align `.aside-actions`, tighten `.page-shell` padding, and apply the same touch-height rule to `.logs-btn` and `.start-btn`.
   - Everything lives behind `max-width` queries. Desktop rendering does not change, and no page markup change beyond the compact-chrome rules.
2. **Page tests in `web.rs`** assert each new rule and the compact-chrome markup, the same way the existing tests assert the kit base and the category chips: the dvh rule, the compact block, the touch heights, the wrapping status, and `.catalog-aside` owning its own row below 768px.
3. **Replay contract test** (guard, not a fix — the code is already right). Drive `/v1/acp` rather than reading bridge internals: two `session/prompt` requests, then a fresh `session/load` on a second connection. Assert one `user_message_chunk` per prompt, in order, each before the assistant chunks of its own turn, each carrying that turn's `_meta.turnId`. A second case restores a fresh bridge from the store those turns wrote and asserts the same sequence. `stamp_turn` merges into `_meta` rather than replacing it, so a stored user chunk keeps its `turnId`.
4. **Live fan-out test.** A stub `services.json` work service (or stub HTTP server) emits its first frame, waits long enough to prove the notification is not held, then settles. Assert the ACP subscriber receives that frame's notification before the prompt response — not on wall-clock totals.
5. **Recorded streaming verdict** in the MR: drive one live turn and keep the evidence — service frames with timestamps, ACP notifications, and which harness path the session used (`services.json` or `harness.json` from the captured session). Say where the delay sits: producer, runtime, or argv harness.
6. **argv runner, only if step 5 shows an argv harness in play.** `default_spawn_harness` + `pump_harness` currently collect all stdout for the transcript and hand it to `complete_session_turn` at exit. Change it to emit the harness output as transcript updates while it runs. Keep stdin/stdout line buffering intact and keep `streamed_updates` honest — `complete_session_turn` skips its collected copy when the harness streamed. Cover it with a stub harness that prints a line, sleeps, then exits, asserting the line reaches the transcript before the process ends. No run-mode `harness.json` exists in this repo today, so this step is conditional; if no argv harness is captured, say so in the MR instead of changing the runner.
7. **Visual pass**, recorded in the MR and not automated: 390×844 and 360×640 on the session page, the sessions list, and the start form — composer visible, no horizontal scroll, buttons tappable.

## Done when

- At 390px the session page fits the visible viewport: the composer sits above the bottom edge, no horizontal scroll, and the Process tab and its chips stay usable.
- The height rule uses viewport-true units with a `vh` fallback and the chat pane keeps `height: 100%` of the stage.
- Below the phone breakpoint the chrome shows name, status chip, tabs and the transcript link only; breadcrumb, raw id, uptime and image ref are hidden; the status line wraps.
- Each sessions-list row at 390px keeps avatar and body in one row and gives the status chip plus Logs/Stop their own full-width row with start-aligned actions.
- `tab-btn`, `process-chip`, `logs-btn` and `start-btn` meet a touch height of 2rem or more below the phone breakpoint.
- Page tests assert the served CSS and markup for each rule above.
- A fresh `session/load` after two prompts replays one `user_message_chunk` per prompt in order, each before its own turn's assistant chunks, with the turn's `_meta.turnId`; a bridge restored from the store written by those turns produces the same sequence. Both are tests.
- A streamed frame reaches an ACP subscriber while its turn is still running — asserted on the notification arriving before the prompt response.
- The MR carries the streaming verdict with its evidence, and either the argv-runner change with its test or a statement that no argv harness was in play.
- The MR records that the chat element's own fixes are `slopkit/ui` work and links the element spec, which has to be filed there by hand (this pipeline can only open MRs in this project).
- `cargo test --manifest-path runtime-rs/Cargo.toml`, `cargo clippy`, and `cargo fmt --check` pass.

## Out of scope

- The chat element's own fixes — minimap scrubbing, the autoscroll lock, the user bubble on replay, error rendering, live text/thinking rendering, the element's narrow-viewport layout. That is `slopkit/ui`.
- Error-marker work on the runtime side: `_meta.error` is already set, and the element reads the ACP stream, not log frames. `SessionPart`/`LogFrame` gain nothing.
- Making a producer stream. A provider or `opencode acp` that emits a thought as one block is outside both repos.
- The Process tab, attach/shell, triggers, the plain-transcript app and its renderer, the `?replay` query on the ACP transport (`session/load` is the contract).
- A phone-first redesign: this pass makes the pages usable at phone widths; it does not rework the desktop layout or the navbar, which comes from the UI bundle.
- A hand-edited runtime version bump — the default-branch `set-version` job owns it.

## Notes

- Keep assertions on the wire shape the element consumes, not on bridge internals.
- Anything conditional on the captured harness path (step 6) still ships in this MR: same crate, and the verdict is the point.
