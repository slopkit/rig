# Session chat window: the runtime's half

Status: draft (kit::spec). Scope: the four chat-window complaints from the MR
brief, split by owner. This repo owns the transcript the chat replays on reload
and the error signal on the frames it emits. The element's own UI (minimap,
scroll lock, bubbles, replay rendering) is a companion epic in `slopkit/ui`,
drafted at the end of this file.

## Problem

Four complaints about the session page chat window:

1. user messages do not show up after reload — every prompt is gone, not only
   the last one
2. the minimap should work as a scrollbar — clicking it scrolls the window
3. the window should scroll to the bottom on each new message, with a small
   lock/unlock button at the bottom of the minimap
4. error messages should be separate from chat bubbles and clearly marked

The chat window is not this repo's code. The page only mounts the element and
hands it data:

- `runtime-rs/crates/rig-runtime/src/web.rs` renders
  `<slopkit-chat id="pane-session" class="log-pane active">` next to the Process
  pane (`<pre id="pane-process">`).
- `CHAT_SCRIPT` (`web.rs`) calls `chat.setSession({ baseUrl, sessionId, agent })`
  and `chat.connect(acpChat({ url: "/v1/acp", sessionId }).source)`.
- The element and its stylesheet come from `SLOPKIT_UI_BASE` (default
  `https://ui.slopkit.dev/`). The runtime points at that host; it does not serve
  or bundle those files. The minimap, the scroll container, the bubbles and the
  rendering of replayed history all sit inside the element's shadow DOM, so no
  change here can reach them.

Two signals cross the boundary, and those are ours.

**Reload history.** The element loads history with ACP `session/load`, which
replays `AcpBridge::transcript` (`acp_transport.rs`). `begin_session_turn` records
the prompt as `user_message_chunk` before the harness runs
(`rig-runtime-core/src/session_turn.rs`), persistence is
`append_session_update`, and boot recovery restores history from the store
(`sessions.rs`). Inspection says the record and the replay are complete, which
points at the element dropping replayed `user_message_chunk`; that has not been
proven against a live reload. Every prompt missing, rather than a race on the
last one, is consistent with the element rendering only agent chunks during
replay.

**Error marking.** A failed turn already produces a chunk with `_meta.error`
(`ERROR_META_KEY` in `rig-runtime-core/src/acp.rs`), and the element sees that on
the ACP stream. The rig-owned log frames do not carry it:
`session_part_from_acp` maps an error chunk to an ordinary `Assistant` part, and
`LogFrame` has no error field, so a surface that renders log frames cannot tell a
failure from a normal reply. Which surfaces read log frames, rather than the ACP
stream, is part of the research below.

## Solution

Settle where the reload loss happens, pin the runtime contract with tests, and
make the error signal usable on every surface the runtime emits.

- **Reload.** Reproduce a reload against a live runtime and capture what
  `session/load` actually sends for a session with several prompts. If the
  replay drops or reorders user chunks, fix it here. If it is complete, the fix
  belongs to the element and this repo's deliverable is the regression tests
  that pin the contract plus the captured evidence.
- **Errors.** Keep `_meta.error` as the marker the ACP stream carries. Decide
  from the research whether anything consuming log frames needs the same signal,
  and add it only where a consumer exists.
- Do not add a second replay path. `session/load` is the contract.

## Delivery shape

- Size: tiny
- Shape: single-task — one `kit::task` MR
- Rationale: a diagnosis against a live runtime, one field if a log-frame
  consumer needs it, and the tests that pin the replay. The element work is a
  separate epic in `slopkit/ui`, drafted below and not a task here.

## Companion epic (draft for `slopkit/ui`)

This repo's tooling can only open MRs in this project, so the epic below must be
filed in `slopkit/ui` by hand (or by running the same scaffolding there). Paste
target: title "Chat window interactions", body on the four element-side items.

- **Minimap as a scrollbar.** Clicking the minimap scrolls the chat to that
  position; dragging follows the pointer. The minimap reflects the viewport
  position.
- **Autoscroll with a lock.** New messages scroll the chat to the bottom while
  the lock is engaged, and the lock button sits at the bottom of the minimap.
  Disengaging it leaves the viewport where the reader put it. The lock survives
  in the element's own state; the page passes it nothing new.
- **Replayed user prompts render.** History replayed by ACP `session/load`
  renders user messages in order, matching a live turn. Every prompt was missing
  after reload on the session page.
- **Errors are not bubbles.** A chunk marked `_meta.error` renders as an error
  block, visually distinct from a chat bubble, with the failure text readable.

## User stories

1. As someone reopening a session page, I want my prompts still in the chat, so
   that the conversation reads the same as before the reload.
2. As someone reading a failed turn, I want the failure marked as an error
   rather than shown as a normal reply, so that I can tell "the agent said this"
   from "the agent broke here".

## Acceptance

- Driving a live runtime, a session with two prompts replays on a fresh
  `session/load` as one `user_message_chunk` per prompt in order, each before the
  assistant chunks of its own turn and carrying that turn's `_meta.turnId`.
  Restarting the runtime (new bridge, history restored from the store) produces
  the same sequence. This is a test, not a manual check.
- The MR records the verdict on the browser-side loss, with the captured
  `session/load` payload and the element's rendering as evidence, and the fix
  lands in the owning repo.
- A failed turn produces one error-marked chunk on the ACP stream and, if a
  log-frame consumer needs it, an error flag on its frame. A normal assistant
  chunk carries neither. The test names the consumer that reads the flag.
- `cargo test --manifest-path runtime-rs/Cargo.toml`, `cargo clippy`, and
  `cargo fmt --check` pass, page tests included.

## Implementation notes

- Replay assertions hang off the existing stamping path: `stamp_turn` merges
  into `_meta` rather than replacing it, so an existing `_meta.error` survives,
  and both live and replayed updates carry the same `turnId`.
- If a log-frame consumer needs the error signal: `SessionPart`
  (`rig-runtime-core/src/session_part.rs`) gains `error: bool`, skipped when
  false; `LogFrame` (`session_logs.rs`) gains `error: Option<bool>`, skipped when
  absent; `session_part_from_acp` reads `_meta.error`. Frames already serialise
  whole on `/v1/sessions/:id/logs/ws`, so the field needs no protocol work beyond
  the structs.
- Do not add a `SessionPartKind::Error`. An error chunk is still assistant text;
  the flag is what separates it from a bubble.
- The Process tab, its four category chips, and process frames stay as they are.
- `web.rs` keeps loading the element from `SLOPKIT_UI_BASE` and keeps the page
  shell unchanged. No shadow-DOM piercing, no rig-side CSS for the minimap, no
  lock state in the page.
- Read the debug runtime from this checkout to reproduce the reload
  (`rig runtime` against the built runtime), and use a session with at least two
  prompts so an ordering bug cannot hide behind a single turn.

## Testing

Test the recorded and replayed sequence, not internal helpers.

- `rig-runtime`: over `/v1/acp`, `session/prompt` twice, then a second
  connection's `session/load`, and assert the client sees user-then-assistant
  notifications per turn, in order.
- `rig-runtime-core`: restore a fresh bridge from a store written by those turns
  and assert the same sequence, which is the restart case.
- If the error flag is added: an `_meta.error` chunk yields a part and frame with
  the flag set; a plain `agent_message_chunk` does not.
- Existing `web.rs` page tests stay green; no page markup changes.

## Out of scope

- The minimap, click-to-scroll, autoscroll, the lock/unlock button, and the
  bubble-versus-error styling. That is `<slopkit-chat>` in `slopkit/ui`.
- Any runtime-side styling hook or attribute for the element beyond what it
  already receives (`sessionId`, `agent`, `baseUrl`, the ACP connection).
- The Process tab, attach/shell, triggers, and the plain transcript's own
  renderer.
- A hand-edited runtime version bump: the default-branch `set-version` job owns
  it.

## Open questions

1. Who reads Session log frames today? If nothing outside the plain transcript
   does, the error flag is a contract-only field and the task should say so
   rather than guess a consumer. The element reads `_meta.error` on the ACP
   stream, so the epic above needs no change here.
2. Is the element's chat fed only by the ACP stream, or does it also render
   Session log frames for the same conversation? That answer decides whether the
   error signal needs one form or two, and the runtime half should not ship a
   duplicate marker nobody reads.
