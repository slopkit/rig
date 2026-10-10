# Session chat window: the runtime's half

Status: draft (kit::spec). Scope: the four chat-window complaints from the MR
brief, split by owner. This repo owns the transcript the chat replays on reload
and the error marker it can render. The element's own UI (minimap, scroll lock,
bubbles) is `slopkit/ui` work and a companion change there.

## Problem

Four complaints about the session page chat window:

1. user messages do not show up after reload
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
  or bundle those files. The minimap, the scroll container, and the bubbles are
  inside the element's shadow DOM, so no change here can touch them.

Two things do cross the boundary, and those are ours.

**Reload history.** The element loads history with ACP `session/load`, which
replays `AcpBridge::transcript` (`acp_transport.rs`). `begin_session_turn` records
the prompt as `user_message_chunk` before the harness runs
(`rig-runtime-core/src/session_turn.rs`), persistence is
`append_session_update`, and boot recovery restores history from the store
(`sessions.rs`). A prompt missing after reload therefore means either that record
and replay is incomplete, or the element drops replayed `user_message_chunk` on
the floor.

**Error marking.** A failed turn already produces a chunk with `_meta.error`
(`ERROR_META_KEY` in `rig-runtime-core/src/acp.rs`), and the element sees that on
the ACP stream. The rig-owned log frames do not carry it:
`session_part_from_acp` maps an error chunk to an ordinary `Assistant` part, and
`LogFrame` has no error field. Anything rendering log frames — the plain
transcript, the Session-stream WebSocket — shows a failure as a normal reply,
which is exactly complaint 4 for those surfaces.

Complaints 2 and 3 are pure element behaviour. Complaint 4 has an element half
(how an error is drawn) and a runtime half (whether the error survives into the
frames the other surfaces render).

## Solution

Cover the runtime half with tests that pin the contract, and fix what they show.

- **Reload replay.** One `user_message_chunk` per prompt, in insertion order,
  each before the assistant chunks of its own turn and carrying that turn's
  `_meta.turnId`. The same sequence after a runtime restart, replayed from the
  SQLite store. If a prompt is missing in the record or the replay, fix it here;
  do not add a second replay path, because `session/load` is the contract.
- **Error flag on the log path.** `SessionPart` and `LogFrame` gain an error
  flag, set from the same `_meta.error` key the ACP chunk uses, so every frame
  the runtime emits can be told apart from a normal reply. The ACP chunk shape
  stays as it is: the element already reads `_meta.error`.

## Delivery shape

- Size: tiny
- Shape: single-task — one `kit::task` MR
- Rationale: two fields and the tests that pin them, in one crate tree. The
  four complaints share one feature (what the chat window can know), so they are
  spec'd together; the element work ships separately in `slopkit/ui` and is not
  a task here.

## User stories

1. As someone reopening a session page, I want my prompts still in the chat, so
   that the conversation reads the same as before the reload.
2. As someone reading a failed turn, I want the failure marked as an error
   rather than shown as a normal reply, so that I can tell "the agent said this"
   from "the agent broke here".

## Acceptance

- Two prompts on one session replay, on a fresh `session/load`, as one
  `user_message_chunk` per prompt in order, each preceding the assistant chunks
  of its own turn, with the turn's `_meta.turnId`. Restarting the runtime (new
  bridge, history restored from the store) produces the same sequence.
- A failed turn produces one error-marked chunk on the ACP stream and a log
  frame with the error flag, live and on replay. A normal assistant chunk
  carries neither.
- `cargo test --manifest-path runtime-rs/Cargo.toml`, `cargo clippy`, and
  `cargo fmt --check` pass, page tests included.

## Implementation notes

- `SessionPart` (`rig-runtime-core/src/session_part.rs`) gains `error: bool`,
  skipped when false; `LogFrame` (`session_logs.rs`) gains
  `error: Option<bool>`, skipped when absent. `session_part_from_acp` reads
  `_meta.error` (the ACP update's reserved key, not a new field). Frames already
  serialise whole on `/v1/sessions/:id/logs/ws`, so the field needs no protocol
  work beyond the struct.
- Do not add a `SessionPartKind::Error`. An error chunk is still assistant text;
  the flag is what separates it from a bubble.
- The Process tab, its four category chips, and process frames stay as they are.
  The Session stream and the plain transcript are the log-frame consumers.
- `web.rs` keeps loading the element from `SLOPKIT_UI_BASE` and keeps the page
  shell unchanged. No shadow-DOM piercing, no rig-side CSS for the minimap, no
  lock state in the page: those belong to the element.
- The turn stamping path is load-bearing for the reload assertions:
  `stamp_turn` merges into `_meta` rather than replacing it, so an existing
  `_meta.error` survives.

## Testing

Test the recorded and replayed sequence, not internal helpers.

- `rig-runtime-core`: enqueue two turns on one session and assert the transcript
  order and per-turn ids; restore a fresh bridge from a store written by the same
  turns and assert the same sequence.
- `rig-runtime`: over `/v1/acp`, `session/prompt` then a second connection's
  `session/load`, assert the client sees user-then-assistant notifications.
- `session_part_from_acp` and log frames: an `_meta.error` chunk yields a part
  and frame with the flag set; a plain `agent_message_chunk` does not.
- Existing `web.rs` page tests stay green; no new page markup is required.

## Out of scope

- The minimap-as-scrollbar, click-to-scroll, autoscroll on new messages, the
  lock/unlock button, and the bubble-versus-error styling. That is
  `<slopkit-chat>` in `slopkit/ui`, served from `ui.slopkit.dev`.
- Any runtime-side styling hook or attribute for the element beyond what it
  already receives (`sessionId`, `agent`, `baseUrl`, the ACP connection).
- The Process tab, attach/shell, triggers, and the plain transcript's own
  renderer beyond the error flag it now receives.
- A hand-edited runtime version bump: the default-branch `set-version` job owns
  it.

## Open questions

1. Ownership split. Complaints 2 and 3 are element-only and complaint 4 is
   mostly element rendering. Confirm this MR still carries the runtime half
   (reload replay plus the error flag), with the element work filed in
   `slopkit/ui`. If the element source is coming into this repo instead, the
   size changes to large and this draft is rewritten.
2. Reload cause. Record and replay look complete on inspection, so the loss is
   probably in the element's rendering of replayed `user_message_chunk`. Is a
   regression test here still wanted as the contract pin, or should item 1 move
   wholly to `slopkit/ui`?
3. Which session showed the missing user message? An id or name lets the stored
   transcript be checked before any code changes. Does it lose every prompt or
   only the last one?
4. Errors. Is `_meta.error` enough for the element to mark a failure, or does it
   need a status word from the runtime (for example a `stopReason` on the
   prompt response) to label the error?
