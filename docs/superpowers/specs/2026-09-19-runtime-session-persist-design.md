# Design: persist sessions across runtime redeploy

**Status:** Accepted
**Date:** 2026-09-19
**Related:** [session root](./2026-08-31-kit-shell-session-root-design.md), [trigger session identity](./2026-09-13-trigger-session-identity-design.md), root [`AGENTS.md`](../../../AGENTS.md)

## Problem

A runtime redeploy (K8s rolling update of the relay pod, or a local `rig` recycle on version mismatch) starts a new process with an empty in-memory `SessionStore`. Session homes survive on the PVC (`$RIG_DATA_DIR/sessions/<id>/`), but the API list is empty. Slack upserts and Agency notes lose the live session; operators have to create new ones.

Nix `suspend` / `resume` only flip status. They do not start MCP or session services. A pod replace kills every child. Sessions cannot keep running across that replace.

## Decision

1. Persist every session in `$RIG_DATA_DIR/rigdb.sqlite` (same file as pulled images and webhook dedup).
2. On listen, load all rows into `SessionStore`, then resume live sessions in the background.
3. Nix start (MCP + services) is one helper used by create, `resume`, and boot.
4. Re-enqueue the last prompt only when that turn was still in flight.

`SessionStore` stays the in-memory API. SQLite is the durable copy. `meta.json` stays filesystem-only (home, workdir, root path).

## Non-goals

- Keeping processes alive across a pod replace (no supervisor, no PID files).
- Persisting process / ACP log rings or login tickets. *(Superseded for the rings themselves: the Rust runtime writes process and ACP frames to the same SQLite store and restores them into the in-memory rings on listen — the ring is the size bound, not the only copy. Login tickets stay non-durable.)*
- Firecracker RAM snapshots (stubs stay status-only).
- A second database.
- Inventing records for session dirs that have no SQLite row.
- Wiping those orphan dirs.

## Store

Table `sessions` in `rigdb.sqlite`, created on open (same pattern as `webhook_dedup`):

```
sessions (
  id TEXT PRIMARY KEY,
  name TEXT UNIQUE,
  agent TEXT NOT NULL,
  backend TEXT NOT NULL,
  status TEXT NOT NULL,
  created_at TEXT NOT NULL,
  error TEXT,
  work_json TEXT,          -- last { prompt, event }
  turn_state TEXT NOT NULL, -- idle | in_flight
  record_json TEXT NOT NULL -- rest of SessionRecord (fs, sandbox, urls, avatar, workdir)
)
```

Write the row on every settled mutation: `beginCreate`, create success/fail, status changes, last work, turn start/finish, delete. Do not write every `creating` progress tick.

On load, columns win for `id`, `name`, `agent`, `backend`, `status`, `created_at`, `error`, `work_json`, and `turn_state`. `record_json` supplies the rest (`fs`, sandbox, urls, avatar, workdir).

*The Rust runtime writes `turn_state` as `idle` on every upsert and never reads `work_json`; both columns stay so a `rigdb.sqlite` written by the TypeScript runtime still opens. Replay state lives in `record_json` as `pendingTurn` (see Replay).*

Delete removes the row after stop.

If the file cannot be opened, refuse to listen.

## Boot

Load every row into `SessionStore` **before** routes accept traffic. Then start recoveries in the background, at most four at a time, so `GET /healthz` stays `{ ok, service, version }`.

| Persisted status | On boot |
|---|---|
| `creating` | Retry create. Reuse `$HOME` if `fs` is already on the record. |
| `running` / `idle` | Park the record as `idle`, then start MCP + session services in that home. A successful start persists `idle`: processes are up, no turn in flight. |
| `suspended` / `stopped` / `failed` | List only. Do not start. |

A session dir with no row is ignored.

nix `resume` accepts only `idle` / `suspended`, and a restarted runtime has no processes to reattach, so boot parks a persisted `running` record as `idle` before calling it. Without that parking, `resume` fails with `cannot resume session in status running`, no processes come back, and the session stays dead until someone recreates it. A successful `resume` also persists `idle`, since starting processes does not start a turn.

## Recover latch

Each session in `creating` | `running` | `idle` has a recover promise. Attach, shell, prompt, resume, stop, and delete wait on it. List and get return the persisted status immediately — do not flip to `creating` during recover. A prompt that lands while a *create* is still running is a separate wait; see Create in flight.

Stop/delete during recover: wait, then stop or delete as today.

## Create stages

Persist after each create stage, not only at the end:

1. `beginCreate` → `creating`, no `fs`.
2. After `prepareSessionFs` → still `creating`, `record_json` now has `fs`.
3. After MCP + services start → `idle` (or `failed`). A create request that carries `work.prompt` queues that turn; the queued turn brackets `running` … `idle` (see Turn status).

Retry:

- No `fs` → full create. If a clone workdir is half-written, delete it first.
- `fs` present → do not rematerialize or re-clone. Start MCP + services on the existing home.

A row whose `$HOME` is gone: `creating` retries full create; `running` / `idle` become `failed`.

## Create in flight

`POST /v1/sessions` persists a `creating` row and returns it; the caller spawns `run_create` in the background. A client can therefore open the chat and send `session/prompt` before that create lands, while the record still has no `fs`.

The inline path waits for the create to settle first (0b2e7f2). `run_turn_and_wait` — `session/prompt` on `/v1/acp` and on the ACP WebSocket — sees `status == Creating` and calls `when_settled(&session.id, CREATE_SETTLE_TIMEOUT_MS)`. `when_settled` polls the store every 100 ms until the record leaves `creating` or 120 s elapse, and returns the record either way.

| Settled as | Turn result |
|---|---|
| `failed` | `code: 1`, `stop_reason: "error"`, output = the record's create error, else `session creation failed` |
| still `creating` at 120 s | `code: 1`, `stop_reason: "error"`, output = `session is still starting; try again in a moment`, `transient: true` |

The ACP transport answers any `stop_reason: "error"` with a JSON-RPC internal error whose `data` is that output, so a chat marks the turn failed instead of rendering an empty reply. Nothing on this path reads `transient`; the queued path is what uses it to keep `pendingTurn`.

Before this, the turn fell through to `ensure_session_runtime` and failed with `session <id> has no filesystem` — the symptom, not the cause.

Queued delivery is unchanged. `settle_trigger_session` already waited on `when_settled` (120 s) before it enqueued. The web form prompt (`POST /sessions/{name}/prompt`) still calls `enqueue_turn` straight away, so a create in flight there is not covered by this wait.

## Nix start

Extract one helper (same secrets/env as create). Use it from create, from `POST /v1/sessions/:id/resume`, and from boot.

`resume` starts processes when the in-memory PID map is empty (always true after a redeploy). After a local recycle, best-effort `stop` then `start` so we do not double-spawn.

Start is serialized per session with work delivery. `SessionRegistry` keeps a runtime lock that `resume`, recovery, and `ensure_session_runtime` all take; `enqueue_turn` and `run_turn_and_wait` call the latter before delivering a turn, so a webhook that lands while recovery is still binding service ports waits instead of POSTing to a port taken from a rewritten `services.json`. `ensure_started` accepts any live status and restarts only when no session process and no agent process are registered. `start_session_services` writes the rebound `services.json` after every service listens, and rolls back the processes it started if that write fails.

## Turn status

`create` and `resume` leave a session `idle`: processes up, no turn in flight. `run_and_settle` brackets each queued turn with `set_live_status(Running)` and, when the harness returns, `set_live_status(Idle)`. The bracket lives inside the queued work, not at delivery, so a turn waiting in the FIFO cannot report the session as running while an earlier turn is the one executing.

`set_live_status` writes only while the record is `creating`, `running`, or `idle`, and only when the new status differs. A turn that settles after a client stopped or suspended the session leaves that status alone, so a late settle never resurrects a session as running. A failed read or write is ignored; the turn's own result is what the caller sees.

`ensure_started` still marks a restarted session `running`, and the turn it is about to admit settles it back to `idle`, so the status is correct once that turn finishes.

The web session detail page polls `GET /v1/sessions/:id` every 5 s while the page token is valid and repaints `#session-status-chip` from the response, so a status change shows without a manual reload. The poll also toggles the chip's `chip-creating` class.

## Replay

*The TypeScript runtime set `turn_state` to `in_flight` while a turn had been accepted and not finished, including create's initial `work.prompt` (set when the session became `running`, before enqueue), and boot re-enqueued `work_json` only then. The Rust runtime does not read either column; HTTP work replay below replaces that mechanism.*

Only an HTTP work turn the service opts into is replayable. `work.replay = true` in `services.json` means the service accepts a caller `idempotencyKey` and re-attaches to an already-admitted submission. The `flue` layer sets it; `modules/agent/service.nix` defaults it false and materialize omits the field when false, so a new runtime running an older agent image keeps the no-replay behavior: no key, no `pendingTurn`, no replay.

Before delivering such a turn, the runtime writes `pendingTurn` (`key`, `work`, optional `receipt`) to the session record, sends the key as `idempotencyKey`, and stores the receipt the service streams early. `run_and_settle` clears `pendingTurn` when the turn settles and keeps it when the transport dropped or timed out (`transient`), because the service may still be running the work. `resume_pending_turn` replays it from boot recovery and before the next work delivery for that session, with the same key. Flue derives the same submission id from the key, so its `read()` attaches to the admitted submission instead of admitting a duplicate. A redeploy mid-turn therefore costs a re-attach, not a second run.

Replay resumes the pending prompt. The ACP work client used to connect with `initialize` + `session/new`, so a replayed turn ran in a new harness session and the previous history was gone. It now sends `session/load` for the id in the session home's `acp-session.json` and falls back to `session/new` only when the harness cannot load it — see [runtime restart](./2026-11-15-runtime-restart-without-losing-work-design.md). ACP work is still never persisted as pending: a replay would run the prompt again.

Replay is one attempt. A settled turn clears `pendingTurn` and leaves the session `idle` if services are up, including a turn the service answered `ok: false`. A turn that dies with the process keeps its `pendingTurn`, and the next boot or work delivery tries again.

## Shutdown

Do not `stop()` live sessions on SIGTERM. That would persist them as `stopped` and they would not come back. Writes are already sync; exit. The next process resumes from SQLite and replays a `pendingTurn`.

SIGTERM/SIGINT drains turns before processes. The runtime sets `draining`, so `enqueue_turn` and `run_turn_and_wait` refuse new work (triggers answer `503`, the web form says the runtime is restarting) and the wait converges. It then waits up to `RIG_SHUTDOWN_TURN_GRACE_MS` (default `60000`) for no session to be `running`, SIGTERMs every tracked session service and MCP server, and gives them `RIG_SHUTDOWN_GRACE_MS` (default `25000`) to exit before SIGKILL. Keep `turn_grace + service_grace` under the k8s `terminationGracePeriodSeconds` (`deploy.nix` sets 120 s). A turn that outlives the budget is replayed (`pendingTurn`) or resumes its harness conversation, so the drain is a courtesy, not the durable guarantee. Status is untouched, so the sessions come back as they were.

See [runtime restart](./2026-11-15-runtime-restart-without-losing-work-design.md).

## Errors

Start or create-retry failure: persist `failed` with the error. The runtime stays up. The session stays in the list.

## Tests

Use a temp `RIG_DATA_DIR`. Cover:

- persist / load
- recover by status
- create retry with and without `fs`
- replay only when `in_flight`
- no rematerialize when `fs` is present
- start failure → `failed`
- prompt waits on the latch
- nix `resume` starts processes
- recover a row persisted as `running`: processes come back and the status settles as `idle`
- a turn sets `running` and settles the session back to `idle`
- a settling turn leaves a `stopped` session stopped
