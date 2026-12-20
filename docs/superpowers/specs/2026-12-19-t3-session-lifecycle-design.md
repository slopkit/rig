# Design: T3 thread sessions — aging stopped sessions, soft fallback, `rig shell .`

**Status:** Draft
**Date:** 2026-12-19
**Track:** M3 (independent of M1, M2, M4, M6)
**Related:** [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md), [session lifecycle](./2026-10-05-session-lifecycle-archive-recycle-gc-design.md), [editor ACP proxy design](./2026-10-31-editor-acp-proxy-design.md)

## Problem

On a box every T3 thread is a rig session. Today:

- T3 sends `session/close` on thread teardown or Stop, and rig answers with
  `stop` (`acp_transport.rs:451-465`). Stopped sessions are never aged, so they
  pile up.
- T3 thread archive and delete reach rig, at best, as the same `session/close`.
- `session/load` of a recycled session is a hard error, so an old thread cannot
  continue.
- The thread terminal is a host shell. There is no quick way into the session
  that backs the thread.

Idle sessions already archive after 15 minutes and `session/load` resumes them;
that stays.

## Design

### Age stopped sessions

The reaper ages `stopped` like `idle`: `stopped` → `archived` after
`RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS` (default 1 hour), then the existing
recycle timer. Default recycle for sessions with a `host` workdir:
`RIG_SESSION_RECYCLE_AFTER_MS`, raised per agent through
`lifecycle.recycleAfterMs`; the box sets 7 days.

Recycling never touches a `host` workdir. Today `remove_session_dirs` removes
`sessions/<id>/workdir`; for a `host` workdir that entry must be a link or
mount point, never the T3 worktree itself. Add a test that recycles a host
session and asserts the bound directory is intact.

### Soft fallback on load

`session/load` of a recycled session:

1. Creates a fresh session with the same agent, inner model and workdir.
2. Returns it under the requested session id mapping (the proxy rewrites ids,
   or the runtime keeps an alias from the old id to the new one).
3. Sends one `session/update` agent message: "The previous session expired.
   This thread continues in a fresh session; earlier tool state is gone, the
   files are unchanged."

The transcript of the old session stays readable through
`/v1/transcripts/{id}`.

Implemented by reusing the id: `SessionRegistry::renew_recycled` writes a
fresh `creating` record under the old id (same agent, backend, workdir, guest
workdir, name, create-time env; no initial work) and the load starts the
create in the background. No alias table is needed, a session-scoped token for
the id keeps working, and the transcript stays one log under that id. Only
`sessions/<id>/state/` survives from the old start; nothing is restored from
it. The ACP binding (`acp`: the selectable flag, the inner model, the
client's `cwd`) is carried over, so a thread whose agent and harness model
were picked with `session/set_config_option` comes back on both: the create's
harness start re-applies `acp.innerModel`. Unbound sessions never age into
`archived` (`stop` leaves them unbound and the reaper deletes them after
`RIG_UNBOUND_SESSION_TTL_MS`), a row without an agent is never started over,
and `rig shell .` skips them.

### `rig shell .`

`rig shell .` (or `rig shell <path>`) finds the live or resumable session whose
guest workdir is the given path, newest first, resumes it if needed, and opens
its PTY. With several matches it lists them. Users can run it by hand in a T3
terminal or set it as their terminal command if T3 allows one.

## Tests

- Reaper: stopped → archived → recycled with per-agent overrides.
- Recycle of a `host` session leaves the host directory intact.
- `session/load` of a recycled session returns a working session and the notice.
- `rig shell .` picks the right session among several workdirs.

## To verify

- Whether T3 thread archive and delete call `session/close` at all; if they do
  not, stopped aging is the only cleanup, which is fine.
