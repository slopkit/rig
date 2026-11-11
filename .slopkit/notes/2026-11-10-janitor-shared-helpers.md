# Janitor tidy: share the avatar mark and UTC timestamps

Survey: 2026-11-10. Direct lane, `kit::refactor`.

This note stands in for the MR description: this run had no MR context, so
`mr_update_description` was unavailable.

## Problem

Two helpers that must stay identical were maintained as copies in different
crates.

- `svg_avatar` renders the deterministic geometric avatar that `rig publish`
  writes as `avatar.svg` and the hosted UI serves at `/avatars/<name>.svg`. It
  existed twice, in `rig-cli/src/registry/publish.rs` (returning `String`) and in
  `rig-runtime-core/src/web.rs` (returning `Vec<u8>`). The two bodies differed
  only in the width of one `unsigned_abs` and in line wrapping, so they produced
  the same bytes; a branding or hash change in one would still diverge the
  published cards from the runtime UI.
- Hinnant's `civil_from_days` and its formatting existed four times:
  `rig-cli/src/registry/card_build.rs` and `rig-core/src/analytics/event.rs`
  (millisecond ISO-8601), `rig-core/src/registry/pull.rs` (second-precision),
  `rig-core/src/registry/s3.rs` (AWS `x-amz-date`). `pull.rs` and `s3.rs` even
  carried the same `civil_from_days_handles_known_epochs` test twice.

## What changes

- New `rig-core/src/core/avatar.rs`: `svg_avatar(name) -> Vec<u8>`, body moved
  verbatim. Both copies are deleted; `publish.rs` calls it directly (no
  `.into_bytes()`), `rig-runtime/src/web.rs` imports it from `rig_core`. A second
  test pins the full output for `deepwriter`, so a re-brand shows up as a test
  edit rather than as a silent change to every card and avatar route.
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

`bun test client/tests` passes: 13 pass, 0 fail, before and after.

Pipeline 16960 (job 81826) compiled this diff for the first time. `rig-core` and
`rig` built and `cargo clippy --all-targets -- -D warnings` was clean for
`rig-cli`. The job then stopped in `cargo fmt --check` on one wrapped line in
`time.rs`; that line now matches rustfmt's suggested output byte for byte, which
is the only change in this revision beyond an added test.

This run's environment has no Rust toolchain and no C compiler (`rusqlite` and
`ring` need one), so I could not run clippy, rustfmt or `cargo test` here. What
was checked locally:

- Every moved body compared with `diff` against its `git show HEAD:` original;
  the avatar body is byte-identical.
- Every changed `.rs` file parses with no syntax errors (tree-sitter Rust
  grammar; the same checker flags a deliberately broken snippet).
- Touched `use` blocks were re-packed the way rustfmt leaves them; moved bodies
  keep their original (already formatted) shape.
- The golden mark's expected bytes came from replaying the hash and the two
  `format!` strings in JavaScript for `deepwriter`, so the test asserts the
  colors (185 and 225) the moved body computes.

## Deliberately left alone

`!70` closed both bullets below except the crate-wide dead-code allow; see
"Follow-up closed" at the end.

- `rig-runtime-core` keeps `chrono` for its own timestamps and for
  parsing/durations in `lifecycle.rs`; folding those onto the helper is a
  separate move. That includes the seven `to_rfc3339_opts(Millis, true)` sites
  the reviewer listed (`acp.rs`, `sessions.rs`, `session_logs.rs`, the two
  backends), which are the last copy of the shape `time.rs` now owns. Worth
  doing, but it touches the runtime's turn path and does not belong in a move
  that the pipeline can barely verify.
- Seven unused `pub` helpers elsewhere (`record_session_turn`,
  `session_update_notification`, `append_acp`, `load_session_updates`,
  `shared_logs`, `default_paths`, `not_implemented`), plus the crate-wide
  `#![allow(dead_code)]` in `rig-cli/src/main.rs` that hides them.

## After the merge (documenter, 9ee630c)

This landed on `main` as `ffa14e2` (merge) plus `9ee630c`
`chore(release): 0.4.202 [skip ci]`. No source MR exists, so the merge itself
carried no description.

Docs inventory for the change: nothing to write. The two new modules carry their
contracts in module docs (`core/time.rs` names the three wire shapes;
`core/avatar.rs` states the mark is deterministic per name and pins it with a
golden test). The only user-visible statements it touches are already in
`AGENTS.md` "Learned User Preferences" — generated marks at
`/avatars/<name>.svg`, `published_at`/`updated_at` in cards, S3 signing — and
none of their wording changed. `docs/superpowers/specs/2026-09-16-rig-analytics-design.md`
still calls the column "event timestamp", which stays accurate at millisecond
precision, so it was left alone.

The note's "no `VERSION` bump" line is superseded: the default-branch pipeline
bumped `VERSION`, `package.json` and `client/package.json` to 0.4.202, which is
what any code push on `main` does, independent of whether the HTTP/API contract
moved.

## Follow-up closed (documenter, !70)

Both items under "Deliberately left alone" above mostly landed in
`refactor: one clock, one read-only-tree walk, seven dead functions gone`
(`!70`, merged as `7482ff5`): the clock, the seven helpers, and the tree walk.
The dead-code allow, one clause of the second item, did not.

- `rig-runtime-core` no longer formats a timestamp by hand.
  `rig_core::core::time::now_rfc3339_millis` replaces six of the seven
  `to_rfc3339_opts(Millis, true)` sites the old line counted: the `Utc::now()`
  calls in `acp.rs`, `session_logs.rs`, both backends, and two in `sessions.rs`,
  the second being the body of the private `now_rfc3339()` wrapper. The seventh
  stays at `sessions.rs:552`, in `run_lifecycle_pass`, where it formats a
  `DateTime<Utc>` the reaper was handed instead of reading the clock — not a
  copy of the clock, so the helper cannot absorb it. `now_millis` replaces the
  four "now in epoch millis" copies (`analytics.rs`, `tokens.rs`, `web.rs`'s
  `current_time_ms`, and the bare `timestamp_millis()` in `store.rs`). `chrono`
  stays for lifecycle parsing and durations.
- All seven unused `pub` helpers are gone.
- The crate-wide `#![allow(dead_code)]` at the top of `rig-cli/src/main.rs` is
  still there, and it is the part of the old bullet that stays open. `!70`
  never touched it; it keeps its own comment, "Phase 0 scaffolds public API that
  later phases consume … Silence dead-code until those callers exist", which has
  nothing to do with the seven deleted helpers. Whether it still suppresses
  anything is not verified here — this environment has no Rust toolchain, so
  only a `cargo check` on a machine that has one can answer. Deleting it is a
  code change, so it needs its own refactor MR, not this note.
- `chmod_tree_writable` now has one owner, `rig-core/src/core/fs.rs`, and its
  module doc states why the walk exists and that it skips links. Two small
  behavior deltas came out of the merge: the walk no longer chmods a link's
  target, which could reach a store path outside the tree being removed, and a
  directory it cannot chmod no longer stops the descent. Both are inside a
  best-effort helper, and `rig repo remove` and publish staging cleanup remove
  the same trees as before.
