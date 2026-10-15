# Design: session lifecycle — idle archive, recycle, and garbage collection

**Status:** Draft
**Date:** 2026-10-05
**Related:** [persist sessions](./2026-09-19-runtime-session-persist-design.md), [session root](./2026-08-31-kit-shell-session-root-design.md), [trigger session identity](./2026-09-13-trigger-session-identity-design.md), root [`AGENTS.md`](../../../AGENTS.md)

## Problem

A session that finishes its turn stays `idle` forever. Its processes stay warm, its `sessions/<id>/` tree stays on the PVC, and its `workdirs/<name>` is never collected. `DELETE /v1/sessions/:id` drops only SQLite rows; the on-disk state survives. Nothing scans `$RIG_DATA_DIR` for directories whose database row is gone. The relay PVC is 20 GiB, so warm idle sessions fill it.

The persist design explicitly listed "wiping those orphan dirs" and "inventing records for session dirs that have no SQLite row" as non-goals. This design supersedes those two non-goals.

## Decision

1. Add `archived` and `recycled` to `SessionStatus`.
2. A runtime background **reaper** ages `idle` → `archived` → `recycled` on a fixed tick.
3. Per-agent timeouts and per-layer **keep paths** travel in the agent `runtime.json` manifest, which already exists and is read by Agency (`gitlab-agency/flake.nix:192-193` reads `.path`). Extend it with a `lifecycle` block; do not add a second manifest and do not delete the file.
4. **Archive** stops processes but keeps home and workdir. **Recycle** removes home and workdir but first copies `context.json` and the declared keep paths into `sessions/<id>/state/`. The transcript stays in SQLite.
5. Runtime periodic GC removes orphan session dirs, unreferenced workdirs, and unreferenced store paths by timestamp. `rig runtime gc` triggers a pass now.

## Status model

`SessionStatus` (`session.rs:11-54`) gains two variants:

| Status | Meaning | Processes | Home / workdir | Listed by default |
|---|---|---|---|---|
| `archived` | Parked after idle timeout | stopped | kept | no |
| `recycled` | Terminal, trimmed | gone | home/workdir removed, `state/` kept | no |

- `is_live()` is unchanged (`creating | running | idle | suspended`), so attach, shell, ACP gating, and boot recovery keep their current meaning. An archived session is not "live".
- Add `is_resumable()` = `idle | archived | stopped`. The trigger path uses it. The HTTP prompt and shell routes keep their own stricter guard (below), so they still reject `stopped` until it is resumed.
- `stopped` is resumable, not terminal: its processes are down but its home is
  still on disk, so `resume` restarts them on that home and the harness
  transcript survives. A trigger on a stopped name wakes it in place instead of
  creating a sibling.
- `recycled` is terminal: it never resumes. A trigger on a recycled name follows the existing terminal-session path and creates a fresh session.

### Timestamps

Three new timestamps and one resolved-config field, stored in `record_json` only (no SQLite schema change, so no migration):

```rust
pub last_active_at: Option<String>, // RFC3339, set on create, every settled turn, and on resume
pub archived_at:    Option<String>,
pub recycled_at:    Option<String>,
pub lifecycle:      Option<SessionLifecycle>,

pub struct SessionLifecycle {
    pub idle_timeout_ms:  u64,
    pub recycle_after_ms: u64,
    pub keep_paths:       Vec<String>,
}
```

`last_active_at` anchors the idle clock; `archived_at` anchors the recycle clock. `SessionRecord` already round-trips unknown JSON, so adding fields is additive.

The reaper lists records (which already decode `record_json`) and filters in memory. There is no new query.

## Agent / layer configuration

### Nix options

`modules/agent/options.nix`:

```nix
agent.lifecycle = {
  idleTimeoutMs  = mkOption { type = int;  default = 900000; };    # 15 min
  recycleAfterMs = mkOption { type = int;  default = 82800000; };  # 23 h
  keepPaths      = mkOption { type = listOf str; default = []; };
};
```

`modules/agent/layer.nix`:

```nix
layer.lifecycle.keepPaths = mkOption { type = listOf str; default = []; };
```

Compose merge: `keepPaths` is the **union of every composed layer plus the agent** — later layers add, none remove. Timeouts are agent-level (no layer winner). Harness layers declare only their own state directories, e.g. OpenCode `~/.local/share/opencode`, Claude `.claude/projects`, Flue its submission store. `[]` by default.

`keepPaths` entries are files or directories relative to `$HOME`; `~` means `$HOME`. A directory is preserved recursively. No globs in v1.

### Manifest

`materialize.nix` writes `runtime.json`, extended from today's `{ path }`:

```json
{
  "path": "/nix/store/...-env/bin",
  "lifecycle": {
    "idleTimeoutMs": 900000,
    "recycleAfterMs": 82800000,
    "keepPaths": ["~/.local/share/opencode", ".claude/projects"]
  }
}
```

`path` is untouched, so Agency's check keeps working. The runtime reads the whole file at create; the dead-file claim in `layers/shell/AGENTS.md:5` and the `layer.nix:241` doc comment are corrected.

### Runtime defaults

`RuntimeConfig` (`config.rs:7-45`) gains:

| Env | Default | Purpose |
|---|---|---|
| `RIG_SESSION_IDLE_TIMEOUT_MS` | `900000` | fallback when the manifest has none |
| `RIG_SESSION_RECYCLE_AFTER_MS` | `82800000` | fallback |
| `RIG_LIFECYCLE_TICK_MS` | `60000` | reaper interval (1 minute) |
| `RIG_GC_MAX_CONCURRENCY` | `1` | cleanup jobs in flight at once |
| `RIG_GC_GRACE_MS` | `3600000` | age before an orphan may be deleted |
| `RIG_RECYCLE_RETENTION_MS` | `0` | `0` = keep recycled state forever |

The manifest value wins over the env fallback. At create the runtime reads `runtime.json` from the materialized home and resolves the effective values onto the record (`lifecycle` field), so a later image change does not retroactively re-age live sessions.

## Reaper

A `tokio::spawn` interval task in `rig-runtime` (the first periodic task in the runtime), spawned next to boot recovery in `main.rs:71-73`. Every `RIG_LIFECYCLE_TICK_MS` it runs one pass:

1. List records.
2. **Archive**: each `idle` whose `lastActiveAt + idleTimeoutMs <= now`. Take the per-session runtime lock, `backend.park` (stop processes), set `status = archived`, `archivedAt = now`, persist.
3. **Recycle**: each `archived` whose `archivedAt + recycleAfterMs <= now`. Preserve and trim (below), set `status = recycled`, `recycledAt = now`, persist.
4. **Orphan GC** (below).

All cleanup jobs in a pass run under one `tokio::sync::Semaphore` with `RIG_GC_MAX_CONCURRENCY` permits (default 1), so passes never stampede. `creating`, `running`, and `suspended` sessions are skipped.

`Backend::park` is a new trait method (`backends/mod.rs`) that stops processes and leaves status to the caller; nix implements it as the body of `stop` (`nix.rs:357-363`) without setting `stopped`. `resume` (`nix.rs:326-344`) accepts `Archived` and `Stopped` in addition to `Idle | Suspended`.

## What recycle keeps and removes

Effective keep set = `record.lifecycle.keepPaths` **plus** `context.json` (runtime-owned, always kept).

For each keep path, resolve under `$HOME` and copy into `sessions/<id>/state/<relpath>` (directory recursive). Then remove:

- `sessions/<id>/home`
- `sessions/<id>/root-path`, `meta.json`, `secretGuard.sock`
- `sessions/<id>/workdir` (the clone workdir)
- `workdirs/<session-id>` only when that default persistent workdir belongs to this session

A `Persistent` workdir with a user-supplied name is **not** removed by recycle; it is shared state and is handled by the orphan GC only when no session references it. A `Host` workdir lives outside `$RIG_DATA_DIR` and is never touched.

SQLite rows (`sessions`, `session_updates`, `session_logs`) are never removed by archive or recycle.

## Re-trigger

- `resolve_trigger_session` (`triggers/prompt.rs`) and `settle_trigger_session` treat `archived` and `stopped` as resumable: resume in place (`backend.resume` restarts MCP + services on the existing home) and run. The terminal test is `is_terminal` (`failed | recycled`); `live_status` keeps `archived` on the live side. Resume runs **before** that check, so a `stopped` name wakes on its surviving transcript instead of being rejected.
- Resume sets `lastActiveAt = now` and clears `archivedAt`, so the reaper cannot immediately re-archive a session that has just been woken before its next turn settles.
- The HTTP prompt guard (`main.rs:425-433`) and the website prompt reject (`web.rs:248-260`) accept `archived` and route through `ensure_session_runtime` / `resume`. They still reject `stopped` (`web.rs:331-345`) — the trigger path resumes it first; a direct prompt or `rig shell` on a stopped session gets a 409 until something resumes it.
- `recycled` stays terminal, so a trigger creates a fresh session as today. Kept state is **archival only** — it is not restored into a replacement session.

## API, CLI, website

- `GET /v1/sessions` excludes `archived` and `recycled` by default. Add `?include=archived|recycled|all`.
- `GET /v1/sessions/by-name/:name` and `GET /v1/sessions/:id` still return any status, so history stays reachable.
- Website summary `GET /` (`web.rs:114-135`) takes `?archived=1` to include archived rows; the default keeps the current `running | idle | creating` filter. The detail page and status chip render the new statuses.
- `rig session list` gains `--archived` and `--all`.
- `rig runtime gc` calls a new authenticated `POST /v1/gc` endpoint on the running runtime (the same background runtime `rig runtime` already starts). It returns per-category counts.

## Garbage collection

A pass (periodic or `POST /v1/gc`) removes, by **filesystem timestamp**, everything older than `RIG_GC_GRACE_MS`:

- `sessions/<id>/` with no `sessions` row.
- `workdirs/<name>` referenced by no session's resolved workdir host path.
- Store paths under `store/nix/store/` referenced by no image-index row and no session `rootStorePath` / materialize path (reuse `remove_store_path`, `local_images.rs:341-351`).

Tiered retention for recycled sessions: when `RIG_RECYCLE_RETENTION_MS > 0`, a `recycled` session older than that loses `sessions/<id>/state/` and its DB rows (including transcript) in the same pass. The default `0` means recycled state and transcript are kept forever, until an operator deletes the session.

The grace window prevents a pass from racing a `creating` session whose row has not landed yet.

## Files touched

- Nix: `modules/agent/options.nix`, `layer.nix`, `lib.nix` (collect keepPaths), `materialize.nix` (write `runtime.json.lifecycle`), flake check; stale docs `layers/shell/AGENTS.md`, `layer.nix:241`.
- Runtime: `session.rs` (variants, fields, helpers), `store.rs` (no schema change; status parse already tolerant), `sessions.rs` (archive/recycle/list filter/resume acceptance), `backends/mod.rs` (`park`), `backends/nix.rs` (`park`, resume), `config.rs` (env), `main.rs` (reaper spawn, `/v1/gc`, include filter, create reads manifest), `web.rs` (`?archived=1`), `triggers/prompt.rs`.
- CLI: `cli/args.rs`, `cli/commands/session.rs`, `runtime` command, `runtime/client.rs`.

## Non-goals

- Firecracker RAM snapshots (the backend stays a stub).
- Restoring recycled state into a new session.
- Globs or patterns in `keepPaths`.
- Deleting user-named persistent workdirs on recycle.
- A general `nix-store --gc` for the destination store; GC is reference- and timestamp-scoped.

## Tests

Rust (temp `RIG_DATA_DIR`):

- `idle` archives exactly at the threshold, not before.
- `archived` recycles at the threshold: keep paths and `context.json` land in `state/`, home and workdir are gone.
- An archived session resumes on trigger and runs.
- A recycled session is terminal: trigger creates a fresh session.
- `GET /v1/sessions` excludes archived/recycled; `?include=all` returns them.
- GC removes an orphan session dir past grace, keeps one inside grace.
- GC removes only unreferenced store paths, and only unreferenced workdirs.
- Retention `0` keeps recycled state forever; a positive value removes it.
- Semaphore holds cleanup concurrency at 1.

Nix check: `agent.lifecycle` and each layer's `keepPaths` materialize into `runtime.json`, and keepPaths are a union (all kept).

CLI: `rig runtime gc` reaches `POST /v1/gc` and prints counts.
