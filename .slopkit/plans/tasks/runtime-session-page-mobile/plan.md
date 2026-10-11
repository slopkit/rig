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

At phone widths the runtime session page is usable: the chat composer is visible, nothing scrolls sideways, the sessions list rows stop cramming their action buttons under the avatar, and the chrome stops eating the screen. The runtime's half of the two chat complaints that are not the element's, replay after reload and text/thinking arriving while a turn runs, is pinned by tests. The MR also carries the evidence for where a slow turn's delay actually sits.

## What the code does today

Grounding, so nobody re-derives it:

- `CSS` (web.rs:1014) and `DETAIL_CSS` (web.rs:1100) land in one `<style>` from `document_head` (web.rs:568), base first. A detail-page rule with the same specificity therefore wins on order alone, which is how the `html` override below works.
- `body.session-page` is `height: 100vh; min-height: 100vh; overflow: hidden` (web.rs:1101), and the base `html, body { margin: 0; min-height: 100vh }` (web.rs:1033) keeps the document taller than a phone's visible viewport.
- Session chrome markup is web.rs:877-897: breadcrumb, avatar, name, `.session-meta` (status chip, raw `id`, `uptime`, `.image-ref`), tabs, `.plain-transcript`, `.stream-status`. The `id` and `uptime` spans carry no class, so hiding them by CSS needs a class each. `.image-ref` is also the agent ref in a sessions-list row (web.rs:691), so the hide rule has to be scoped to `.session-meta .image-ref`.
- `.catalog-row` is `auto 1fr` at base and `auto 1fr auto` at `min-width: 768px` (web.rs:1057, 1063). `.catalog-aside` (web.rs:1062) is the third child, so below 768px it wraps under the avatar and is squeezed into the avatar column. `.stream-status` is `white-space: nowrap` (web.rs:1123).
- Page tests live in `web.rs::tests` (web.rs:1375) and cover only `kit_base_from` and `document_head`. `SessionDetailView` and `render_detail_page` are private to the module, so a test can build a view and render the served page.
- `session/load` over `/v1/acp` is the handler at acp_transport.rs:365. It walks `registry.bridge().transcript(&id)`, maps each stored update to a `SessionUpdate`, merges `_meta.turnId` when `update_turn_id` finds one, and sends a `session/update` notification per update in stored order. `stamp_turn` (acp.rs:225) merges into `_meta` instead of replacing it and `push_update` (acp.rs:76) stamps the active turn, so a stored user chunk keeps its turn id.
- Turns: `enqueue_session_turn` (session_turn.rs:48) sets the active turn, records the user chunk through `begin_session_turn`, hands `bridge_update_callback` to the harness so every update reaches the bridge while the turn runs, then calls `complete_session_turn` (acp.rs:254). That last function skips its collected copy when `streamed_updates` is true and the updates were already pushed, so the transcript does not duplicate a streamed turn.
- HTTP work already fans out live: `deliver_http_work` (harness_runner.rs:374) reads NDJSON frames and calls `on_update` per frame (`read_ndjson_work`, harness_runner.rs:479). The argv path is the only one that holds transcript text back: `default_spawn_harness` (harness_runner.rs:269, called at harness_runner.rs:776) collects stdout in `pump_harness` (harness_runner.rs:313), sends it to the Process log as it arrives, and returns it as one string that `complete_session_turn` records once at exit.
- Tests share process globals. `acp_bridge()` is a `OnceLock` (acp.rs:212) and `SessionRegistry::new` (sessions.rs:53) attaches that same bridge and restores every persisted update into it, so an isolated test needs its own `AcpBridge::new(...)`. Precedent for a stub server on a std thread with a `TcpListener` is `secret_guard.rs:234`.
- CI runs, per manifest: `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -- -D warnings`, `cargo fmt --manifest-path runtime-rs/Cargo.toml --all -- --check`, `cargo test --manifest-path runtime-rs/Cargo.toml` (.gitlab-ci.yml:309).

## Steps

1. **Mobile pass in `runtime-rs/crates/rig-runtime/src/web.rs`.** All of it behind `max-width` queries. Desktop rules stay as they are.

   `DETAIL_CSS`, replacing the current `body.session-page` line:

   ```css
   html { height: 100%; min-height: 0; }
   body.session-page { display: flex; flex-direction: column; height: 100vh; height: 100dvh; min-height: 0; overflow: hidden; background: var(--page-bg); }
   ```

   The `vh` line comes first so a browser without `dvh` keeps today's behavior. `html` needs its own rule because the base `html, body { min-height: 100vh }` would otherwise leave the document scrollable. Every page that carries `DETAIL_CSS` is the session detail page, so a bare `html` selector is exact here.

   New compact block at the end of `DETAIL_CSS`, with the closing brace on its own line so the page test can slice it:

   ```css
   @media (max-width: 640px) {
     .session-chrome { padding: 0.3rem 0.6rem; gap: 0.3rem 0.6rem; }
     .session-chrome vk-breadcrumb { display: none; }
     .session-raw-id, .session-uptime, .session-meta .image-ref { display: none; }
     .stream-status { white-space: normal; overflow-wrap: anywhere; }
     .tab-btn, .process-chip { min-height: 2rem; display: inline-flex; align-items: center; }
   }
   ```

   The one markup change, so those selectors have something to hit (web.rs:886-888):

   ```html
   <span class="session-raw-id">id {id}</span>
   <span class="session-uptime">uptime {uptime}</span>
   ```

   Name, status chip, tabs, and the transcript link stay visible. The stage keeps `flex: 1; min-height: 0` and the chat pane keeps `min-height: 0; height: 100%`; both are already right, so leave them and pin them with a test.

   In base `CSS`, a new block at the end. `.stop-btn` joins the touch rule because it sits in the same `.aside-actions` row and would otherwise stay shorter than 2rem next to the others:

   ```css
   @media (max-width: 767px) {
     .page-shell { padding: 1.1rem 0.9rem 3rem; }
     .catalog-aside { grid-column: 1 / -1; align-items: flex-start; }
     .aside-actions { justify-content: flex-start; }
     .logs-btn, .stop-btn, .start-btn { min-height: 2rem; display: inline-flex; align-items: center; justify-content: center; }
   }
   ```

2. **Page tests in `web.rs::tests`.** Add one helper, `fn media_block(css: &str, query: &str) -> &str`, that finds `@media (query) {` and slices to the next newline followed by `}`. Then, one test per rule, asserting the served CSS and markup exactly as `document_head_carries_the_base` does today:
   - `session_page_height_is_viewport_true_with_a_fallback`: `body.session-page` carries `height: 100vh` before `height: 100dvh` (compare byte offsets), plus `min-height: 0` and `overflow: hidden`; and `DETAIL_CSS` rules `html` with `min-height: 0`.
   - `session_page_compact_chrome_below_the_phone_breakpoint`: in the `max-width: 640px` block, `.session-chrome` padding, `vk-breadcrumb { display: none`, `.session-raw-id`, `.session-uptime`, and `.session-meta .image-ref` are all hidden.
   - `session_page_status_wraps_and_controls_meet_touch_height`: the same block sets `white-space: normal` on `.stream-status`, and its `.tab-btn`/`.process-chip` rule sets `min-height: 2rem`.
   - `chat_pane_fills_the_stage`: `DETAIL_CSS` still has `.session-stage > slopkit-chat.log-pane { min-height: 0; height: 100%`.
   - `catalog_aside_gets_its_own_row_below_the_tablet_breakpoint`: in `CSS`, the `max-width: 767px` block has `.catalog-aside { grid-column: 1 / -1`, start-aligned `.aside-actions`, and tighter `.page-shell` padding; the `min-width: 768px` rule still makes the row three columns.
   - `catalog_and_start_controls_meet_touch_height`: that first block sets `min-height: 2rem` for `.logs-btn`, `.stop-btn`, and `.start-btn`.
   - `served_session_page_has_the_compact_chrome_hooks`: build a `SessionDetailView` fixture, call `render_detail_page(&view, "valid")`, and assert the served HTML has `class="session-raw-id"`, `class="session-uptime"`, `class="image-ref"` inside `.session-meta`, both tabs, the status line, the plain-transcript link, the `<slopkit-chat` element, and the inlined `height: 100dvh` rule.

3. **Replay contract test**, in `rig-runtime/src/acp_transport.rs`. A guard, not a fix, and the code is already right. First pull the mapping out of the `session/load` handler into one function the handler calls:

   ```rust
   fn transcript_notifications(session_id: &SessionId, updates: &[AcpUpdate]) -> Vec<SessionNotification>
   ```

   It keeps today's behavior: stored order, skip an update that will not parse as a `SessionUpdate`, merge the stored `_meta.turnId` when there is one. The handler keeps sending what it returns plus the `_rig/*` notifications.

   `load_replays_one_user_chunk_per_prompt_in_order`: build `AcpBridge::new(SessionLogStore::new(1024))` and a `SessionRecord`, then run two real turns through `enqueue_session_turn` (session_turn.rs:48) with turn ids `t1` and `t2`. Each `run` closure pushes one `agent_thought_chunk` and one `agent_message_chunk` through the `on_update` callback it is given and returns `HarnessRunResult { streamed_updates: true, updates: Some(vec![thought, answer]), .. }`, which is what a streaming service does. Serialize `transcript_notifications(&SessionId::from("s1"), &bridge.transcript("s1"))` with `serde_json::to_value` and assert on those frames, not on bridge state:
   - exactly two `user_message_chunk` frames, texts `first` then `second`, in that order;
   - each user chunk sits before the assistant chunks of its own turn and after every chunk of the earlier turn;
   - every frame of a turn, the user chunk included, carries `params.update._meta.turnId` for that turn;
   - `method` is `session/update` and `params.sessionId` is the session id.

   `load_replays_the_same_sequence_from_the_store`: same two turns, but `bridge.set_store(SessionStore::open(tempdir))` first. Then replay `store.load_all_session_updates()` into a fresh `AcpBridge::new(...)` through `bridge.restore(session_id, at, update)`, the loop `SessionRegistry::new` runs, and assert the frame vector is byte-identical to the live one, turn ids included.

4. **Live fan-out test**, in `rig-runtime-core/src/session_turn.rs` tests. `live_frame_reaches_the_subscriber_before_the_turn_settles`. A helper `stub_ndjson_service(frames: Vec<String>, hold_ms: u64) -> u16` binds `127.0.0.1:0` on a std thread, accepts one connection, writes `HTTP/1.1 200 OK`, `content-type: application/x-ndjson`, `connection: close`, sends the first frame, sleeps `hold_ms`, sends the settlement frame, closes. Then: subscribe to the bridge for the session, spawn `enqueue_session_turn` whose `run` closure calls `deliver_http_work(&url, body, Some(on_update), Some(5_000))` with `hold_ms` at 500, and race `tokio::time::timeout(Duration::from_secs(2), rx.recv())` against the turn. Assert the notification arrives, that the turn task is not finished at that moment, that the frame carries the turn's `_meta.turnId`, and that the transcript holds the frame once. The 5s delivery timeout keeps a broken stub from hanging CI. This is the assertion the spec asks for, the notification arriving before the prompt response, without a wall-clock total.

5. **Streaming verdict.** Live run, evidence pasted into the MR. Pull an agent, `rig session create --backend nix`, then read the captured session's `harness.json` and `services.json` from the host (`$RIG_DATA_DIR/sessions/<id>/home/`), which answers which harness path ran. Send one prompt and timestamp what arrives: tail `/v1/sessions/<id>/logs/ws` from a throwaway `bun` script that prints the arrival time and stream of each frame, and compare the `session` frames (thinking or message chunks) with the `process` frames emitted while the turn runs. Report which path was used, the frame and notification times, and whether the delay sits in the producer, the runtime, or the argv runner. Do the same once for an OpenCode-stacked agent if one is pulled, since that is the ACP service path.

6. **argv runner, only if step 5 shows an argv harness in play.** From the spec's reading, no agent in this repo declares a run-mode `harness.json` today, so expect this to be a no-op and say so in the MR with the `harness.json` evidence. If a run harness does show up: `pump_harness` gains an `Option<UpdateCallback>`, splits stdout on newlines, and emits one `agent_message_chunk` per line while the process runs, keeping the Process log and line buffering as they are; `default_spawn_harness` threads the callback through; the run branch in `run_session_harness` passes the turn's `on_update` instead of `None` and reports `streamed_updates: true` with the collected lines in `updates` so `complete_session_turn` does not duplicate them. Cover it with a stub harness script (`echo line; sleep 0.5`) asserting the line reaches `on_update` before the child exits.

7. **Visual pass.** 390x844 and 360x640 on the session page, the sessions list, and the start form: composer above the bottom edge, no horizontal scroll, buttons tappable. Written into the MR, not automated.

## Files

- `runtime-rs/crates/rig-runtime/src/web.rs`: the CSS blocks, the two span classes, the page tests.
- `runtime-rs/crates/rig-runtime/src/acp_transport.rs`: `transcript_notifications` plus the two replay tests.
- `runtime-rs/crates/rig-runtime-core/src/session_turn.rs`: the fan-out test and its stub server helper.
- `runtime-rs/crates/rig-runtime-core/src/harness_runner.rs`: only if step 6 fires.
- MR comments: the streaming verdict, the visual pass, the pointer to the `slopkit/ui` element spec.

## Done when

- At 390px the session page fits the visible viewport: the composer sits above the bottom edge, no horizontal scroll, and the Process tab and its chips stay usable.
- The height rule uses viewport-true units with a `vh` fallback, the document carries no leftover `min-height: 100vh`, and the chat pane keeps `height: 100%` of the stage.
- Below the phone breakpoint the chrome shows name, status chip, tabs and the transcript link only; breadcrumb, raw id, uptime and image ref are hidden; the status line wraps.
- Each sessions-list row at 390px keeps avatar and body in one row and gives the status chip plus Logs/Stop their own full-width row with start-aligned actions.
- `tab-btn`, `process-chip`, `logs-btn` and `start-btn` meet a touch height of 2rem or more below the phone breakpoint. `.stop-btn` matches them.
- The seven page tests above pass, covering the served CSS and the compact-chrome markup.
- A fresh `session/load` after two prompts replays one `user_message_chunk` per prompt in order, each before its own turn's assistant chunks, with the turn's `_meta.turnId`; a bridge restored from the store written by those turns produces the identical frame sequence. Both are tests.
- A streamed frame reaches an ACP subscriber while its turn is still running, asserted on the notification arriving before the turn settles.
- The MR carries the streaming verdict with its evidence, and either the argv-runner change with its test or the statement that no argv harness was in play.
- The MR records that the chat element's own fixes are `slopkit/ui` work and links the element spec, which has to be filed there by hand (this pipeline can only open MRs in this project).
- `cargo test --manifest-path runtime-rs/Cargo.toml`, `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -- -D warnings`, and `cargo fmt --manifest-path runtime-rs/Cargo.toml --all -- --check` pass.

## Risks and decisions

- **Replay test rides at the handler seam, not over a WebSocket.** Driving `/v1/acp` from a test needs an ACP-over-WebSocket client as a new dev-dependency plus a registry session with a live backend; neither exists today, and `cargo` cannot be probed from the planner sandbox. Instead the test runs the real turn machinery (`enqueue_session_turn`, the same call the prompt handler makes) and asserts on the notifications produced by the handler's own mapping function, serialized. The wire shape the element consumes is still what gets asserted. If the developer finds an in-process ACP client available in `agent-client-protocol`, swapping the second case onto it is welcome but not required.
- **Global bridge.** Any test that wants a clean transcript must build its own `AcpBridge::new(...)`; `SessionRegistry::new` and `acp_bridge()` share one process-wide bridge, so a "restarted runtime" test written against `SessionRegistry` would silently reuse the live history.
- **`dvh` fallback order** is the whole point of the pair of declarations. The page test asserts the order, so a formatter or a tidy-up cannot quietly drop the `vh` line.
- **Clippy runs with `-D warnings` over `--all-targets`.** Test-only code counts, including the stub server's `let _ =` on socket writes and any unused helper.
- **Runtime paths trigger the build and publish jobs** through `.rig-code-paths`, and the default-branch `set-version` job owns the version bump. Do not hand-edit `VERSION`.
- **The element's own height.** The chat element is a custom element served from `SLOPKIT_UI_BASE`, so it must fill `100%` of the stage. If it uses viewport units internally, mobile will still clip, and that is the element spec's line to hold, not this MR's.
- **Landscape phones and the on-screen keyboard** can still clip the composer; the element pins the composer inside its own stage. Note it in the visual pass if it shows up, and leave it to `slopkit/ui`.

## Out of scope

- The chat element's own fixes: minimap scrubbing, the autoscroll lock, the user bubble on replay, error rendering, live text/thinking rendering, the element's narrow-viewport layout. That is `slopkit/ui`.
- Error-marker work on the runtime side: `_meta.error` is already set, and the element reads the ACP stream, not log frames. `SessionPart`/`LogFrame` gain nothing.
- Making a producer stream. A provider or `opencode acp` that emits a thought as one block is outside both repos.
- The Process tab's behavior, attach/shell, triggers, the plain-transcript app and its renderer, the `?replay` query on the ACP transport (`session/load` is the contract).
- A phone-first redesign: this pass makes the pages usable at phone widths; it does not rework the desktop layout or the navbar, which comes from the UI bundle.
- A hand-edited runtime version bump, the default-branch `set-version` job owns it.

## Notes

- Keep assertions on the wire shape the element consumes, not on bridge internals. In the fan-out test that means the frame the subscriber receives, in the replay test the serialized notification.
- Anything conditional on the captured harness path (step 6) still ships in this MR: same crate, and the verdict is the point.
