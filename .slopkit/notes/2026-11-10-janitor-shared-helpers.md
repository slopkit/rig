# Janitor tidy: share the avatar mark and UTC timestamps

Survey: 2026-11-10. Direct lane, `kit::refactor`.

This note stands in for the MR description: this run had no MR context, so
`mr_update_description` was unavailable.

## Problem

Two helpers that must stay identical were maintained as copies in different
crates.

- `svg_avatar` — the deterministic geometric avatar that `rig publish` writes as
  `avatar.svg` and the hosted UI serves at `/avatars/<name>.svg` — existed
  byte-for-byte twice: `rig-cli/src/registry/publish.rs` (returning `String`) and
  `rig-runtime-core/src/web.rs` (returning `Vec<u8>`). A branding or hash change
  in one would silently diverge the published cards from the runtime UI.
- Hinnant's `civil_from_days` and its formatting existed four times:
  `rig-cli/src/registry/card_build.rs` and `rig-core/src/analytics/event.rs`
  (millisecond ISO-8601), `rig-core/src/registry/pull.rs` (second-precision),
  `rig-core/src/registry/s3.rs` (AWS `x-amz-date`). `pull.rs` and `s3.rs` even
  carried the same `civil_from_days_handles_known_epochs` test twice.

## What changes

- New `rig-core/src/core/avatar.rs`: `svg_avatar(name) -> Vec<u8>`, body moved
  verbatim. Both copies are deleted; `publish.rs` calls it directly (no
  `.into_bytes()`), `rig-runtime/src/web.rs` imports it from `rig_core`.
- New `rig-core/src/core/time.rs`: one `civil_from_days`, three pure formatters
  (`rfc3339_millis`, `rfc3339_secs`, `amz_date`) and three `now_*` wrappers.
  `card_build.rs`, `card.rs`, `publish.rs`, `analytics/event.rs`, `registry/pull.rs`
  and `registry/s3.rs` call those; the four local copies and the duplicated test
  are gone, and the formatting tests moved next to the formatting with their
  exact-epoch assertions.

No format string, hash, color, or call-site result changes. `pull.rs` split the
clock with truncating `/` and `%`; the shared helper uses `div_euclid` /
`rem_euclid`. Both agree for any instant since the epoch, which is every value
`SystemTime::now()` returns.

## Acceptance criteria

- Card `published_at`, catalog `updated_at`, `flake-ref.json` `resolved_at`,
  analytics `timestamp`, and the S3 signing date are the same strings as before.
- `/avatars/<name>.svg` and the published `avatar.svg` are the same bytes.
- `cargo clippy --all-targets -- -D warnings`, `cargo fmt --all -- --check`
  and `cargo test` pass for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`;
  `bun test client/tests` still passes.
- No CLI, HTTP, or on-disk contract change, so no `VERSION` bump.

## Proof

This run's environment has no Rust toolchain and no C compiler (`rusqlite` and
`ring` need one), so clippy, rustfmt and `cargo test` could not run here — the
pipeline's `test` job is the first real compile of this diff. What was checked:

- Every moved body compared with `diff` against its `git show HEAD:` original;
  the avatar body is byte-identical.
- Every changed `.rs` file parses with no syntax errors (tree-sitter Rust
  grammar; the same checker flags a deliberately broken snippet).
- `bun test client/tests`: 13 pass, 0 fail, before and after.
- Touched `use` blocks were re-packed the way rustfmt leaves them; moved bodies
  keep their original (already formatted) shape.

## Deliberately left alone

- `rig-runtime-core` keeps `chrono` for its own timestamps and for
  parsing/durations in `lifecycle.rs`; folding those onto the helper is a
  separate move.
- Seven unused `pub` helpers elsewhere (`record_session_turn`,
  `session_update_notification`, `append_acp`, `load_session_updates`,
  `shared_logs`, `default_paths`, `not_implemented`), plus the crate-wide
  `#![allow(dead_code)]` in `rig-cli/src/main.rs` that hides them.
