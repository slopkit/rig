# Rust toolchain upgrade for rig runtime and CLI, with measured compile times

Status: draft, 2026-10-09

Checked against `main` (9b21e415). This MR's branch predates the Rust CLI, so this file describes main, not the branch it sits on.

## Brief as typed

> Please upgrade rust toolchain for rig runtime and CLI. Compare conpile times and post results.

## Decision

Unstable everywhere, for the CLI build, the runtime build, CI, devenv, and the `layers/rust` session toolchain. I read "unstable" as the **nightly** channel. If you meant beta, say so, because beta pins to a numbered release and none of the date pinning below applies.

Nightly is published every day, so "nightly" is not a version. The pin has to be a **date** (`nightly-2026-10-08`), chosen once and used everywhere. Without a date, two runs of the same commit can use different compilers, which makes the compile-time comparison meaningless.

## Where the toolchain comes from today

Main builds the CLI (`rig-cli/`, binary `rig`) and the runtime (`runtime-rs/`, `rig-runtime`) with Rust. Five paths decide which compiler they get, and they do not agree:

| Path | What picks rustc | Pinned? |
|---|---|---|
| `rig-cli/rust-toolchain.toml` | `channel = "stable"`, components clippy and rustfmt | No version. Covers `rig-cli/` only; `runtime-rs/` has no toolchain file |
| CI `test` job | `nix shell nixpkgs#cargo nixpkgs#rustc nixpkgs#clippy nixpkgs#rustfmt` | Follows the runner's nixpkgs channel, so stable. It ignores `rust-toolchain.toml` because `rustup-init` cannot run on the NixOS runner |
| `scripts/build-rig-musl.sh`, `scripts/build-runtime-musl.sh`, `scripts/build-rig-darwin.sh` | `builtins.getFlake "github:oxalica/rust-overlay"` plus `github:NixOS/nixpkgs/nixos-unstable`, then `rust-bin.stable.latest.default` | Neither flake has a rev, so both re-resolve on every run |
| `devenv.nix` | `pkgs.cargo`, `pkgs.rustc` from devenv-nixpkgs (`devenv.lock`) | Follows the lock, so stable |
| `layers/rust/default.nix` | `pkgs.rustc`, `pkgs.cargo`, `pkgs.clippy`, `pkgs.rustfmt` for agent sessions | Follows the engine's nixpkgs, so stable |

`rig-cli/Cargo.toml` declares `rust-version = "1.85"`, a floor rather than a pin, and edition 2021.

## Work

1. Record the starting point. For each path in the table, print `rustc -V` and `cargo -V` and write down the exact version. That table goes in the MR.
2. Pick the nightly date. Default: the most recent nightly that passes clippy, fmt, and both test suites.
3. Pin that date everywhere:
   - `rust-toolchain.toml` gets `channel = "nightly-<date>"` with clippy and rustfmt, and moves to the repo root or is duplicated into `runtime-rs/` so both workspaces see it.
   - The CI `test` job stops using `nixpkgs#rustc`. Nixpkgs ships stable only, so it moves to a rust-overlay shell with `rust-bin.nightly."<date>".default`, the same trick the release scripts already use. This stays NixOS-safe; rust-overlay ships prebuilt binaries, unlike the rustup installer.
   - The three release scripts switch from `rust-bin.stable.latest.default` to `rust-bin.nightly."<date>".default`, and the two remote flakes get a rev so nothing re-resolves mid-build.
   - `devenv.nix` gains the rust-overlay input and selects the same nightly instead of `pkgs.rustc`.
   - `layers/rust/default.nix` takes the same nightly, so sessions and release builds agree.
4. Add a drift check: one script or test that pulls the nightly date out of each place and fails when they disagree, wired into CI.
5. Expect fallout from a newer compiler and deal with it in this MR:
   - New clippy lints under `-D warnings`. Fix them, or allow them with a one-line reason.
   - `cargo fmt --check` compares against nightly rustfmt, which is not byte-identical to stable rustfmt. Run `cargo fmt` with the pinned nightly and include the resulting reformat here, so CI is not left red for the next person.
   - A nightly ICE or regression. Pick an earlier date, note which one failed and how.
6. Measure, same host, with the protocol below.
7. Post the results with a verdict.

Do not adopt `#![feature(...)]` anywhere in this change. The toolchain moves; the language level does not.

## Measurement protocol

Rows, per toolchain version (current stable, then the pinned nightly) and per workspace:

- `cargo build --release` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`, cold and warm
- the cross builds CI ships, run through the scripts so the flags match: `scripts/build-rig-musl.sh x86_64-unknown-linux-musl`, `scripts/build-runtime-musl.sh x86_64-unknown-linux-musl`, `scripts/build-rig-darwin.sh aarch64-apple-darwin`
- `cargo clippy --manifest-path <manifest> --all-targets -- -D warnings`
- `cargo test --manifest-path <manifest>` up to the point tests start running

Cold means an empty `CARGO_TARGET_DIR`. Leave `CARGO_HOME` warm, which is how CI runs. Three runs per row, median and spread, wall-clock seconds.

One host for both versions, same load. State the machine and the runner tag, and do not compare a laptop against a shared runner. On a project this size anything under about 20% is noise, so report that instead of claiming a win.

Also record `rustc -V`, the lockfile changes, and the binary size and boot numbers from `scripts/rig-cli-metrics.sh`. A nightly that builds faster but ships a larger or slower binary is not a win, and with `opt-level = "z"` plus thin LTO the size number is the one most likely to move.

## Not in scope

- Adopting nightly-only language features.
- Raising `rust-version` past 1.85. A nightly toolchain still satisfies that floor; the floor exists for people on stable.
- Edition 2024 migration and the lints it turns on.
- Rebuilding CI around rustup. `rustup-init` cannot run on the NixOS runner.
- The Bun CLI sources still in the tree.

## Done means

- A table in the MR showing which rustc each path used before, and which it uses after.
- One nightly date across CI, the release scripts, devenv, and `layers/rust`, with the drift check green.
- No unpinned remote flake left in the build scripts.
- Clippy clean under `-D warnings` and `cargo fmt --check` green with the pinned nightly.
- A comparison table with the rows above, the medians, the host, and a verdict: keep this date, move to another, or go back to stable.
- CI green: clippy, fmt, both test suites, and the publish builds.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one date pinned in six places, one drift check, one measurement report. The nightly date and the numbers it produced only make sense together, so they ship in one task.

## Open questions

1. Nightly date: newest that builds green (my default), or a date you want?
2. Where does the report live: MR comment plus a note under `docs/superpowers/research/`, or just the comment?
3. MSRV and edition: leave both alone (my default), or take edition 2024 while the compiler is already nightly?
