# Rust toolchain upgrade for rig runtime and CLI, with measured compile times

Status: draft, 2026-10-09

Checked against `main` (9b21e415). This MR's branch predates the Rust CLI, so this file describes main, not the branch it sits on.

## Brief as typed

> Please upgrade rust toolchain for rig runtime and CLI. Compare conpile times and post results.

## Where the toolchain comes from today

Main builds the CLI (`rig-cli/`, binary `rig`) and the runtime (`runtime-rs/`, `rig-runtime`) with Rust. Five paths decide which compiler they get, and they do not agree:

| Path | What picks rustc | Pinned? |
|---|---|---|
| `rig-cli/rust-toolchain.toml` | `channel = "stable"`, components clippy and rustfmt | No version. Covers `rig-cli/` only; `runtime-rs/` has no toolchain file |
| CI `test` job | `nix shell nixpkgs#cargo nixpkgs#rustc nixpkgs#clippy nixpkgs#rustfmt` | Follows the runner's nixpkgs channel. It ignores `rust-toolchain.toml` on purpose, because `rustup-init` cannot run on the NixOS runner |
| `scripts/build-rig-musl.sh`, `scripts/build-runtime-musl.sh`, `scripts/build-rig-darwin.sh` | `builtins.getFlake "github:oxalica/rust-overlay"` plus `github:NixOS/nixpkgs/nixos-unstable`, then `rust-bin.stable.latest.default` | Neither flake has a rev, so both re-resolve on every run |
| `devenv.nix` | `pkgs.cargo`, `pkgs.rustc` from devenv-nixpkgs (`devenv.lock`) | Follows the lock |
| `layers/rust/default.nix` | `pkgs.rustc`, `pkgs.cargo`, `pkgs.clippy`, `pkgs.rustfmt` for agent sessions | Follows the engine's nixpkgs |

`rig-cli/Cargo.toml` declares `rust-version = "1.85"`, which is a floor rather than a pin, and edition 2021.

So "which rustc" is answered three different ways: rustup's idea of stable, whatever nixpkgs the runner happens to have, and two remote flakes fetched without a rev. Compile-time numbers taken today would measure the machine more than the compiler, and the release scripts can pull a different compiler between two runs of the same commit.

## Work

1. Record the starting point. For each path in the table, print `rustc -V` and `cargo -V` and write down the exact version. That table goes in the MR. Without it the comparison has no anchor.
2. Pick one version for the CLI and the runtime. Default is latest stable at the time of work.
3. Pin it in everything that builds rig: a real version in `rust-toolchain.toml` (or one root-level file covering both workspaces), the same version in the CI `test` job and the three release scripts through rust-overlay (`rust-bin.stable."<version>".default`), and the same in `devenv.nix`. Give the remote flakes in the release scripts a rev so a run stops moving underneath us.
4. Add a drift check: one script or test that reads the version out of each place and fails when they disagree, wired into CI.
5. Measure both versions, same host, with the protocol below.
6. Keep the existing shape checks: `scripts/rig-cli-metrics.sh` on the built binary for size and boot time, plus clippy `-D warnings`, `cargo fmt --check`, and tests for both manifests.
7. Post the results, with a verdict.

## Measurement protocol

Rows, per version and per workspace:

- `cargo build --release` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`, cold and warm
- the cross builds CI actually ships, run through the scripts so the flags match: `scripts/build-rig-musl.sh x86_64-unknown-linux-musl`, `scripts/build-runtime-musl.sh x86_64-unknown-linux-musl`, `scripts/build-rig-darwin.sh aarch64-apple-darwin`
- `cargo clippy --manifest-path <manifest> --all-targets -- -D warnings`
- `cargo test --manifest-path <manifest>` up to the point tests start running

Cold means an empty `CARGO_TARGET_DIR`. Leave `CARGO_HOME` warm, which is how CI runs. Three runs per row, report the median and the spread, in wall-clock seconds.

One host for both versions, same load. State the machine and the runner tag, and do not mix a laptop with a shared runner. On a project this size anything under about 20% is noise, so say that instead of claiming a win.

Also record `rustc -V`, the lockfile changes, and the binary size and boot numbers. A bump that saves build time but grows the binary or slows startup is not a win.

## Not in scope

- Edition 2024 migration and the new lints that come with it.
- Raising `rust-version` past 1.85. That floor can stay; if the bump proves it wrong, that is a separate change.
- Rebuilding CI around rustup. `rustup-init` cannot run on the NixOS runner.
- Anything about the Bun CLI sources that still sit in the tree.

## Done means

- A table in the MR showing which rustc each path used before, and which it uses after.
- One version across CI, the release scripts, and devenv, with the drift check green.
- No unpinned remote flake left in the build scripts.
- A comparison table with the rows above, the medians, the host, and a verdict: keep, revert, or follow up.
- CI green: clippy, fmt, both test suites, and the publish builds.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: a pin change, a drift check, and one measurement report. The numbers only mean something next to the change that produced them, so both belong in one task, and both fit in one review.

## Open questions

1. Version: latest stable, or one you already have in mind?
2. Does `layers/rust` move with it? That is the toolchain agents get in a session, a different consumer from the release builds.
3. Where does the report live: MR comment plus a note under `docs/superpowers/research/`, or just the comment?
4. MSRV and edition: leave both alone (my default), or take edition 2024 in the same pass?
