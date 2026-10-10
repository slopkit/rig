# Design: writable per-session Nix store

**Status:** Accepted
**Date:** 2026-10-08
**Related:** [session root](./2026-08-31-kit-shell-session-root-design.md), [session lifecycle](./2026-10-05-session-lifecycle-archive-recycle-gc-design.md), [root devenv ADR](../../adr/2026-09-01-root-devenv-dx-only-adr.md), root [`AGENTS.md`](../../../AGENTS.md)

## Problem

The `nix` backend binds the shared store into the session root read-only
(`--ro-bind <shared store> /nix/store`) and leaves `/nix/var/nix` as an empty
directory. A session can read store paths but cannot add to the store or update
the store database, so project tooling that realizes paths — `devenv`,
`nix develop`, `nix build` — fails inside the session.

## Decision

A `nix`-backend session gets a private writable store layered over the shared
one:

| Piece | Guest view | Host source |
|---|---|---|
| `/nix/store` | bwrap overlay, shared store as lower | `$RIG_DATA_DIR/sessions/<id>/nix/upper` (upper), `nix/work` (work dir) |
| `/nix/var/nix` | writable bind | `$RIG_DATA_DIR/sessions/<id>/nix/state` |
| `nix` | on `PATH` as `/nix/store/…/bin` | runtime `nix` copied into the shared store at create |

bwrap argv when the mount is present:

```
--overlay-src <shared store> --overlay <upper> <work> /nix/store
--dir /nix/var/nix --bind <state> /nix/var/nix
```

`/dev` and `/proc` stay empty dirs and `/nix` stays a dir. `PATH` becomes
`/bin:/usr/bin:<nix bin dir>`.

`prepare_session_fs` seeds the session store DB once, at create, by copying the
shared `<store>/../var/nix/db` into `nix/state/db` (only when `state/db` does not
exist yet). `nix` then treats the shared paths as valid, and any new path is
written into the overlay upper instead of the shared store.

## Read-only fallback

`SessionFs::nix_store_mount()` returns a mount only when all three of `nix_upper`,
`nix_work`, and `nix_state` are set, which `prepare_session_fs` does only after
creating the three directories. Any failure leaves the session on the previous
path: `--dir /nix/store` plus the read-only bind of the shared store, and no
extra `PATH` entry. The four `SessionFs` fields (`nix_upper`, `nix_work`,
`nix_state`, `nix_bin`) are `Option` and skip serialization when absent, so a
record written before this change, and a resume of it, keeps the old behavior.

`ensure_store_nix()` is best effort for the same reason. It canonicalizes
`resolve_nix()` (`NIX` → `PATH` → `RIG_NIX_BIN` → `$HOME/.local/bin/nix`), copies
that package into the shared store when it is not already there, and returns its
`/nix/store/…/bin`. It returns `None` when the canonical path is not under
`/nix/store` (nix-portable) or when the copy fails; the session keeps the overlay
and simply has no `nix` on `PATH`.

The fallback covers preparation, not the local bwrap. `build_argv` passes
`--overlay-src` unconditionally when a mount is present, so a bwrap older than
0.11 — including the nix-portable binary the installer links — fails the spawn
instead of degrading to the read-only bind.

## Wiring

| Call site | Overlay |
|---|---|
| Harness (`harness_runner.rs`) | yes |
| MCP / session processes (`session_processes.rs`) | yes |
| Session services (`session_services.rs`) | yes |
| `rig shell` PTY (`rig-runtime/src/ws.rs`) | no |
| Trigger handler probe (`triggers/handler.rs`) | no |

## Known limits

- The seeded DB is a snapshot taken at create. A path added to the shared store
  later has no row in the session DB.
- Nothing caps the overlay upper. `remove_session_dirs` (`sessions.rs`)
  enumerates `home`, `workdir`, `root-path`, `meta.json`, and
  `secretGuard.sock`, so `nix/` survives delete and recycle; the directory goes
  away only when the orphan sweep of `rig runtime gc` collects the whole
  `sessions/<id>` tree.
- Built paths stay in the session upper. Nothing promotes them to the shared
  store or a cache, so two sessions build the same path twice.
- No test asserts the overlay argv today. MR !25 ran
  `cargo check -p rig-runtime-core -p rig-runtime`; an agentix test is pending.

## Follow-ups

- Promote upstream-signed paths to Attic at session end.
- Enforce bwrap ≥ 0.11, or probe `--overlay-src` support before passing it.
- Quota and GC for the overlay upper.
- Overlay for the `rig shell` PTY and the trigger handler probe.
- Agentix test for the overlay store.
