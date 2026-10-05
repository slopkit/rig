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

Delete removes the row after stop.

If the file cannot be opened, refuse to listen.

## Boot

Load every row into `SessionStore` **before** routes accept traffic. Then start recoveries in the background, at most four at a time, so `GET /healthz` stays `{ ok, service, version }`.

| Persisted status | On boot |
|---|---|
| `creating` | Retry create. Reuse `$HOME` if `fs` is already on the record. |
| `running` / `idle` | Park the record as `idle`, then start MCP + session services in that home. A successful start persists `running`. |
| `suspended` / `stopped` / `failed` | List only. Do not start. |

A session dir with no row is ignored.

nix `resume` accepts only `idle` / `suspended`, and a restarted runtime has no processes to reattach, so boot parks a persisted `running` record as `idle` before calling it. Without that parking, `resume` fails with `cannot resume session in status running`, no processes come back, and the session stays dead until someone recreates it.

## Recover latch

Each session in `creating` | `running` | `idle` has a recover promise. Attach, shell, prompt, resume, stop, and delete wait on it. List and get return the persisted status immediately — do not flip to `creating` during recover.

Stop/delete during recover: wait, then stop or delete as today.

## Create stages

Persist after each create stage, not only at the end:

1. `beginCreate` → `creating`, no `fs`.
2. After `prepareSessionFs` → still `creating`, `record_json` now has `fs`.
3. After MCP + services start → `running` (or `failed`).

Retry:

- No `fs` → full create. If a clone workdir is half-written, delete it first.
- `fs` present → do not rematerialize or re-clone. Start MCP + services on the existing home.

A row whose `$HOME` is gone: `creating` retries full create; `running` / `idle` become `failed`.

## Nix start

Extract one helper (same secrets/env as create). Use it from create, from `POST /v1/sessions/:id/resume`, and from boot.

`resume` starts processes when the in-memory PID map is empty (always true after a redeploy). After a local recycle, best-effort `stop` then `start` so we do not double-spawn.

Start is serialized per session with work delivery. `SessionRegistry` keeps a runtime lock that `resume`, recovery, and `ensure_session_runtime` all take; `enqueue_turn` and `run_turn_and_wait` call the latter before delivering a turn, so a webhook that lands while recovery is still binding service ports waits instead of POSTing to a port taken from a rewritten `services.json`. `ensure_started` accepts any live status and restarts only when no session process and no agent process are registered. `start_session_services` writes the rebound `services.json` after every service listens, and rolls back the processes it started if that write fails.

## Replay

`turn_state` is `in_flight` while a turn has been accepted and has not finished, including create’s initial `work.prompt` (set when the session becomes `running`, before enqueue). `enqueueSessionTurn` sets `in_flight` at start and `idle` when the turn finishes.

Boot re-enqueues `work_json` only when `turn_state` is `in_flight`. Do not replay a completed Slack/ACP prompt.

Replay resumes the pending prompt, not the harness conversation. The ACP work client connects with `initialize` + `session/new`, so a replayed turn runs in a new harness session and the previous history is gone. The runtime answers `session/load` only for clients that attach to a rig session (root `AGENTS.md`, Layer processes).

Replay is one attempt. On error, finish the turn (`turn_state=idle`) and leave the session `running` if services are up. If the process dies mid-replay, `in_flight` stays and the next boot tries again.

## Shutdown

Do not `stop()` live sessions on SIGTERM. That would persist them as `stopped` and they would not come back. Writes are already sync; exit. The next process resumes from SQLite.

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
- recover a row persisted as `running`: processes come back and the status settles as `running`
