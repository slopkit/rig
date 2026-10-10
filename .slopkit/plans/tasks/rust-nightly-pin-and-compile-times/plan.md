---
title: Nightly Rust toolchain pinned in one date, with compile-time comparison
status: "status::draft"
kind: task
spec: toolchain-upgrade
source_mr_iid: 28
split_from_mr_iid: 28
---
---
title: Nightly Rust toolchain pinned in one date, with compile-time comparison
status: "status::draft"
kind: task
spec: toolchain-upgrade
source_mr_iid: 28
split_from_mr_iid: 28
---
# Task: Nightly Rust toolchain pinned in one date, with compile-time comparison

Read `.slopkit/specs/toolchain-upgrade/SPEC.md` first — it holds the decision, the measurement protocol, and the acceptance list. This is the whole spec as one shippable change: the pin and the numbers it produced only make sense together.

## Goal

Every path that compiles Rust for the CLI (`rig-cli/`, binary `rig`) and the runtime (`runtime-rs/`, `rig-runtime`) uses one pinned nightly, `nightly-<date>`, with a drift check that fails CI when the dates disagree. The MR reports per-path rustc versions before/after and a compile-time comparison against the current stable.

## Steps

1. **Starting point.** For each of the five paths (see the SPEC table), print `rustc -V` and `cargo -V` and record the exact versions for the MR table.
2. **Pick the date.** Default: the newest nightly that passes clippy, `cargo fmt --check`, and both test suites. If it ICEs or regresses, step back one date and say which failed and how.
3. **Pin it in all five places.**
   - `rig-cli/rust-toolchain.toml`: `channel = "nightly-<date>"`, components `["clippy", "rustfmt"]`. Move it to the repo root or duplicate into `runtime-rs/` so both workspaces pick it up.
   - `.gitlab-ci.yml` `test` job: drop `nixpkgs#rustc`/`#cargo`/`#clippy`/`#rustfmt` for a rust-overlay shell using `rust-bin.nightly."<date>".default`. Nixpkgs ships stable only, and `rustup-init` cannot run on the NixOS runner — rust-overlay is prebuilt, so this stays NixOS-safe.
   - `scripts/build-rig-musl.sh`, `scripts/build-runtime-musl.sh`, `scripts/build-rig-darwin.sh`: `rust-bin.stable.latest.default` → `rust-bin.nightly."<date>".default`, and give both `builtins.getFlake` lines (`oxalica/rust-overlay`, `NixOS/nixpkgs`) a rev so nothing re-resolves mid-build.
   - `devenv.nix`: rust-overlay input, same nightly instead of `pkgs.rustc`/`pkgs.cargo`.
   - `layers/rust/default.nix`: same nightly, so sessions and release builds agree.
4. **Drift check.** One script or test that extracts the date from each place and fails on disagreement; wire it into CI.
5. **Fallout from the newer compiler.**
   - Fix new clippy lints under `-D warnings`, or allow with a one-line reason.
   - Run `cargo fmt` with the pinned nightly and include the reformat, so nightly rustfmt's diff against stable does not leave CI red.
6. **Measure.** Follow the SPEC's protocol exactly: per workspace and toolchain (current stable, then the pinned nightly), `cargo build --release` cold (empty `CARGO_TARGET_DIR`, warm `CARGO_HOME`) and warm, the three cross builds run through the scripts, `cargo clippy --all-targets -- -D warnings`, `cargo test` up to the point tests start. Three runs per row, median and spread, wall-clock seconds, same host for both versions, machine and runner tag stated. Also record `rustc -V`, `Cargo.lock` changes, and the binary size and boot numbers from `scripts/rig-cli-metrics.sh`.
7. **Post the MR table plus the verdict** — keep this date, move to another, or go back to stable. Anything under ~20% is noise; say so instead of claiming a win.

Do **not** add `#![feature(...)]` anywhere. The toolchain moves; the language level does not.

## Done when

- The MR shows which rustc each path used before and after.
- One nightly date across CI, the release scripts, devenv, and `layers/rust`; the drift check is green (and fails when a date is edited out of line).
- No unpinned remote flake left in `scripts/build-*.sh`.
- Clippy clean under `-D warnings`; `cargo fmt --check` green with the pinned nightly.
- Comparison table with the SPEC's rows, medians, host, and a verdict.
- CI green: clippy, fmt, both test suites, publish builds.

## Out of scope

- Nightly-only language features; edition 2024 migration and its lints.
- Raising `rust-version` past `1.85`.
- Rebuilding CI around rustup.
- The Bun CLI sources still in the tree.

## Notes

- Spec defaults, unless a human overrides in the MR: newest green nightly; report as an MR comment plus a note under `docs/superpowers/research/`; MSRV and edition left alone.
- Do not upgrade the toolchain in `rig-cli/rust-toolchain.toml` alone — a half-pinned tree is exactly what the drift check exists to catch.
- The first plan MR for this task (!29, branch `plan/rust-nightly-pin-and-compile-times`) was merged by mistake before any work started, so it carried only this file and nothing else. That merge changed no source; the implementation lands in the MR that carries this file. Treat `main` as untouched by it.
