# Design: ACP WebSocket transport

**Status:** Accepted
**Date:** 2026-10-02
**Related:** [OpenCode ACP session service](./2026-09-13-opencode-acp-session-service-design.md), [agent streaming protocols](../research/2026-08-30-agent-streaming-protocols.md), [Flue hooks and session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md), runtime [`AGENTS.md`](../../../AGENTS.md)

## Problem

The runtime is the ACP server editors talk to, but its transport is `POST /v1/sessions/:id/acp`: one JSON-RPC request per HTTP call, and `session/prompt` returns only after the turn completes, with updates drained into the response. There is no way for a client to receive `session/update` notifications live over the same channel.

The logs WebSocket (`/v1/sessions/:id/logs/ws`) streams, but its session frames are already mapped to rig's `LogFrame` shape (`text` / `kind` / `tool`). The raw ACP update is discarded, so an ACP client cannot get canonical `session/update` from it.

Roast (and the reusable chat component) need canonical ACP streaming. Rather than reconstruct ACP from mapped log frames, the runtime should expose a real ACP transport that pushes raw updates.

## Decision

Add a **bidirectional ACP WebSocket**: `GET /v1/sessions/:id/acp/ws`.

- Client → server: JSON-RPC requests and notifications (`initialize`, `session/new`, `session/load`, `session/prompt`, `session/cancel`, …), one JSON-RPC message per WebSocket message.
- Server → client: ACP `session/update` notifications pushed live as the agent works, plus JSON-RPC responses.
- Raw updates are the same objects the bridge already records; no mapping to `LogFrame`.

The HTTP `/v1/sessions/:id/acp` endpoint and the logs WebSocket are unchanged. `handleAcpRequest` already wraps the JSON-RPC server, so the WS is a thin transport adapter over it. The runtime keeps auto-answering `session/request_permission` internally (the backing agent's permissions are not forwarded to the editor in v1).

## Implementation

### Bridge subscription

`AcpBridge` (`runtime/src/acp.ts`) gains:

```ts
subscribe(sessionId: string, listener: (update: unknown) => void): () => void;
```

`pushUpdate` calls subscribers synchronously after recording the update, so every update path (`beginSessionTurn`, harness `onUpdate`, `completeSessionTurn`) is observed. A `sessionUpdateNotification(sessionId, update)` helper builds the ACP envelope:

```json
{ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "…", "update": { "sessionUpdate": "…" } } }
```

### Shared upgrade auth

`authorizeSessionUpgrade` moves to `runtime/src/handlers/session-upgrade-auth.ts` (token via bearer header, `?access_token=`/`?token=`, or cookie; session lookup). The logs WS handler uses the same helper; its old `authorizeLogsUpgrade` name is retired.

**Update (2026-10-08):** the Bun runtime these paths belong to is gone; the Rust
runtime serves `/v1/acp`. Its WebSocket handshake also accepts a session token from
`POST /v1/sessions/{id}/token` — `Sec-WebSocket-Protocol`, then
`rig.acp.first-message` + `initialize._meta.sessionToken`, then the `access_token` /
`token` query parameter — and binds the connection to exactly one session. Bearer and
cookie keep global scope. The `session/prompt` readiness guard moved into the core
registry as well: `run_turn_and_wait` waits out a `creating` create before it runs the
turn ([session persist](./2026-09-19-runtime-session-persist-design.md#create-in-flight)).
Details:
[Flue hooks and session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md).

### WS handler

`runtime/src/handlers/acp-ws.ts`:

- `onAcpOpen(ws, deps)`: resolve the session, subscribe to the bridge, send each update as a `session/update` notification. Returns the unsubscribe.
- `onAcpMessage(ws, deps, message)`: parse the JSON-RPC message; for `session/prompt`, apply the same readiness guards as `postAcp` (`whenReady`, `whenSettled`, running/idle); call `handleAcpRequest`; send the response when the request has an `id`. Notifications get no response. Malformed JSON gets a `-32700` parse error.
- Close: the route calls the returned unsubscribe.

### Route

`runtime/src/routes/acp-ws.ts` registers `.ws("/v1/sessions/:id/acp/ws")`, mirroring `logs-ws.ts` (auth in `beforeHandle`, per-socket unsubscribe in a `WeakMap`). Composed in `routes/index.ts`.

## Tests

- `tests/acp.test.ts`: bridge `subscribe` fires raw updates and stops after unsubscribe.
- `tests/acp-ws.test.ts`: `authorizeSessionUpgrade` accepts/rejects; `onAcpOpen` streams `session/update` notifications; `onAcpMessage` runs a stub `session/prompt` and returns a JSON-RPC result; unknown method returns `-32601`; malformed JSON returns `-32700`.

## Contract and versioning

New endpoint; new field on an internal type. Bump `runtime/package.json` `version` (and the root monorepo version) per [`AGENTS.md`](../../../AGENTS.md). No backward-compatibility shims.

## As built (3534d24)

Prompt turns no longer run on the dispatch loop. `on_receive_request!(PromptRequest)` used
to await `run_turn_and_wait` before returning, so a connection could not read its next
prompt until the turn ended, and the session's pending updates were drained to whichever
client asked last, with no way to tell two turns apart. Turns now queue, carry an id, and
can be cancelled.

### Turns

- The handler mints a turn id (`uuid::Uuid::new_v4`) and calls
  `cx.spawn(run_prompt_turn(...))`, so the JSON-RPC reader accepts the next prompt
  immediately. Ordering is the per-session FIFO in `enqueue_session_work` (a per-session
  tokio mutex held across the harness run), not the transport:
  `concurrent_turns_run_fifo_and_stamp_their_own_turn` asserts the order `t1`, `t2` for two
  prompts issued at once.
- `enqueue_session_turn` gained `Option<&str> turn_id` and marks it on the bridge
  (`AcpBridge::set_active_turn`) for the span of the turn body. While it is set,
  `push_update` merges `_meta.turnId` into every update the turn produces
  (`stamp_turn`, which leaves other `_meta` keys alone), and the bridge clears it when the
  turn settles. `active_turn` reads it back.
- `run_prompt_turn` subscribes to the bridge before the turn is admitted, so no update is
  missed, and drops updates whose `_meta.turnId` is not its own. Two clients prompting the
  same session therefore each see only their own turn. After the turn settles it drains
  what arrived in the gap and answers.
- The prompt response carries the same `_meta.turnId` (`PromptResponse::…meta(turn_meta)`),
  with `StopReason` mapped from the harness `stop_reason`: `cancelled`, `refusal`,
  otherwise `end_turn`. A turn that failed is still a JSON-RPC error whose `data` is the
  harness output.
- `session/load` replay keeps the stored `_meta.turnId` on the replayed notifications, and
  the `_rig/*` notifications below go out after the transcript.
- `session/load` also subscribes the connection to the session before taking the replay
  snapshot (`AcpBridge::subscribe_with_snapshot`), then relays every later update to it
  until the connection closes. A browser refresh therefore keeps streaming a turn that
  the old, dead connection started; a prompt the same connection sends is left to the
  relay, so its updates are not sent twice. Tests:
  `subscribe_with_snapshot_splits_history_from_live_updates` and
  `a_reloaded_connection_streams_the_running_turn`.

### Cancellation

- `session/cancel` reads the session's active turn from a `TurnRegistry` (turn id to
  `watch::Sender<bool>`, one registry per connection) and signals only that turn, so
  prompts queued behind it keep their place and still run. The scoped-connection check is
  unchanged: a cross-session cancel is dropped.
- `$/cancel_request`, the ACP cancellation notification for a request in flight, is
  observed through `responder.cancellation()` in the same `select!`. Dropping the turn
  future releases the FIFO slot, so a prompt that had not started is removed and a running
  turn stops waiting.
- When the cancelled turn was the active one, the runtime also sends `session/cancel` to
  the session's ACP harness (`cancel_acp_work` in
  [`session_services.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_services.rs))
  and clears the active turn. Either way the client gets
  `PromptResponse` with `StopReason::Cancelled` and `_meta.turnId`.
- Tests: `turn_registry_cancels_only_the_targeted_turn` (the other turn's watch is
  untouched, a cleared turn cannot be cancelled), `active_turn_stamps_every_update`,
  `stamp_turn_preserves_existing_meta`.

### `_rig/*` extension notifications

Three ACP extension notifications follow each turn and each `session/load`.
`_rig/session_context` goes out before the answer, on a load with the transcript. The two git
ones come after the answer, once git has run, so git never holds up an answer. They are
dropped when the client closed the session, loaded it again or saw a later turn end in the
meantime. They carry the session data the chat's
Context/Files/Git/Diff tabs render, so those tabs update without polling.

| Method | Payload |
|---|---|
| `_rig/session_context` | `sessionId`, `agent`, `backend`, `status`, `workdir`, `base`, `context` (secret values redacted) |
| `_rig/git_status` | `sessionId`, `status` (`branch`, `clean`, `entries`) |
| `_rig/file_diff` | `sessionId`, `diff` (`base`, `path`, `diff`, `untracked`) |

A session with no filesystem sends none of them, and the two git methods are skipped when
the workdir is not a repository (`git_status` / `git_diff` return an error, which is
dropped). The same three payloads are available as token-scoped HTTP reads; see
[session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md#as-built-3534d24).

### Also in this commit

- [`layers/echo`](../../../layers/echo) and `agents/echo` are a scripted ACP harness: on
  `session/prompt` they emit a list of `session/update` notifications and answer
  `end_turn`, with no LLM and no secrets. The prompt text is a compact JSON script
  (`{"chunks": [...]}`) when it parses as one, otherwise a built-in script. The layer
  materializes `harness/echo/acp.py` and declares `services.echo` with `work.kind = "acp"`.
  It exists for local UI work on the turn, cancel, and transcript paths.
- The web UI resolves its SlopKit UI base from `SLOPKIT_UI_BASE` instead of a hardcoded
  host; see
  [the transcript spec](./2026-10-02-rig-chat-transcript-design.md#as-built-3534d24).

### Docs still to update

[`AGENTS.md`](../../../AGENTS.md) is an agent instruction file, so this change did not
touch it. Its Sessions and transcript paragraphs say nothing about `_meta.turnId`, the
per-turn update filter, `session/cancel` versus `$/cancel_request`, the `_rig/*`
notifications, or the `echo` image that exercises them by hand.
