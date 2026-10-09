# Rust nightly pin for the CLI and the runtime

2026-10-09. One nightly date builds `rig-cli/` and `runtime-rs/` from CI, the
release scripts, devenv and `layers/rust`. The date and the numbers it produced
belong in the same change, so the measurement lives here too.

## The pin

`nightly-2026-10-08`: rustc 1.101.0-nightly (1d81eb4ad 2026-10-07), cargo
0.102.0-nightly (f3865b2a4 2026-09-29).

Nightly is a daily build, so "nightly" is not a version and the pin has to be a
date. 2026-10-08 and 2026-10-09 are both fully published (rustc, cargo, clippy,
rustfmt and rust-std for all four targets we cross-build). I pinned the previous
day on purpose: a nightly that has had a day to land in mirrors is the one an
hour-old `nix flake` resolution is least likely to miss. If 2026-10-09 measures
green, move the date in the eight places below; the drift check is the only
thing that has to agree.

## Where the compiler comes from

| Path | Before | After |
|---|---|---|
| `rust-toolchain.toml` (new, repo root) | no file; `runtime-rs/` had none and resolved whatever `cargo` was on `PATH` | `nightly-2026-10-08`, clippy and rustfmt |
| `rig-cli/rust-toolchain.toml` | `channel = "stable"`, no version, so rustup resolved 1.99.0 (b940084d7, 2026-09-28) at install time | the same pinned date |
| CI `test` job | `nix shell nixpkgs#cargo #rustc #clippy #rustfmt` from the runner's channel, no pin in the repo. The repo's own nixpkgs rev (`d2f6794`, 2026-08-30) ships 1.97.1 | rust-overlay `rust-bin.nightly."2026-10-08"` at overlay rev `4ca2963`, runner nixpkgs rev `d2f6794` |
| `scripts/build-rig-musl.sh`, `build-runtime-musl.sh`, `build-rig-darwin.sh` | `rust-bin.stable.latest.default` (1.99.0 today) from two unpinned flakes, so both refs re-resolved on every run | the pinned date, both flakes pinned to revs |
| `devenv.nix` | `pkgs.rustc` and `pkgs.cargo` from devenv-nixpkgs rolling (rev `256551e4`, 2026-08-26), which moves with the lock | the pinned date, rust-overlay at rev `4ca2963` |
| `layers/rust/default.nix` | `pkgs.rustc`, `pkgs.cargo`, `pkgs.clippy`, `pkgs.rustfmt` from the engine nixpkgs, 1.97.1 at rev `d2f6794` | one nightly toolchain, so sessions and release builds agree |

Two of the "before" rows follow a channel rather than a version, so no exact
string can be written down for them from outside the runner. Everything in the
"after" column is one date and two flake revs, and the CI `test` job prints the
`rustc -V`, `cargo -V`, `cargo clippy -V` and `cargo fmt --version` it actually
used.

The compiler got newer, the language level did not: no `#![feature(...)]`, no
edition change, and `rust-version = "1.85"` stays where it is.

Layer modules get `pkgs` and `layers` in scope and no flake inputs, so
`layers/rust` cannot take a rust-overlay input the way a normal flake can. It
imports the overlay from a rev-pinned `builtins.getFlake` reference instead. The
rev is what keeps the evaluation from re-resolving; the alternative was threading
an input through every consumer workspace.

## Drift check

`scripts/check-rust-toolchain.sh` reads the date from the eight places above and
fails when they disagree, when a place loses its pin, or when a
`builtins.getFlake` reference in a build script or the CI job has no rev. CI runs
it as the `rust-toolchain-drift` job on every MR that touches build paths, before
anything compiles. It checks `.gitlab-ci.yml` for its own invocation, so removing
the wiring fails the job too.

Checked locally: the baseline passes, and a date edited out of line, a deleted
pin and a de-pinned flake ref each fail with the offending file named.

## Compile-time comparison

The protocol is in `.slopkit/specs/toolchain-upgrade/SPEC.md`.
`scripts/measure-rust-toolchains.sh` runs it:

```sh
bash scripts/measure-rust-toolchains.sh --toolchain current-stable > /tmp/stable.tsv
bash scripts/measure-rust-toolchains.sh --toolchain nightly        > /tmp/nightly.tsv
bash scripts/measure-rust-toolchains.sh --summarize /tmp/stable.tsv /tmp/nightly.tsv
```

Both runs take the same rev-pinned flakes, so only the compiler differs between
them. Per workspace the rows are a cold and a warm `cargo build --release`,
`cargo clippy --all-targets -- -D warnings` and `cargo test --no-run` (the SPEC
stops at the point tests start), `REPS` times each (default 3), and the summary
prints the count, median, min and max. `--rows all` adds the three cross builds
run through `scripts/build-*.sh` plus the binary size and boot numbers from
`scripts/rig-cli-metrics.sh`. Cross rows only run for the nightly toolchain,
because the scripts are pinned to it; the previous compiler's cross numbers come
from the pre-change commit.

CI runs the same two commands as the manual `rust-toolchain-compare` job, so both
toolchains are measured on one runner with one load. Play it from the MR and
paste the result here.

### Results

Not measured yet. The change was written in a sandbox with no rustc, no C
compiler and no nix, so nothing could be compiled, formatted or timed there.
Fill this in from `rust-toolchain-compare` (or the commands above on one
machine), then say keep, move or go back to stable. On a project this size
anything under about 20% is noise, and that is worth writing down rather than
reporting as a win.

| Row | current stable | nightly-2026-10-08 |
|---|---|---|
| build rig-cli release cold | | |
| build rig-cli release warm | | |
| build runtime-rs release cold | | |
| build runtime-rs release warm | | |
| clippy rig-cli | | |
| clippy runtime-rs | | |
| test rig-cli | | |
| test runtime-rs | | |
| cross rig-cli musl x86_64 | n/a, scripts pinned to nightly | |
| cross runtime musl x86_64 | n/a | |
| cross rig-cli darwin arm64 | n/a | |

Also worth recording: `Cargo.lock` changes, the `rig-linux-x64` size, and the
boot numbers from `scripts/rig-cli-metrics.sh`. A nightly that builds faster and
ships a larger or slower binary is not a win, and with `opt-level = "z"` plus
thin LTO the size is the number most likely to move.

Host: to be stated with the runner tag and both toolchain versions, from the
stderr header the script prints. Do not compare a laptop against a shared runner.

Verdict: pending.

## What is verified and what is not

Verified: the drift check (baseline and three tamper cases), `bash -n` on every
script, the summarizer, and the argument handling of the measurement script.

Not verified here, first checked by the `test` job: clippy under `-D warnings`,
`cargo fmt --check` against nightly rustfmt, and both test suites with the new
compiler. If nightly rustfmt wants to reflow anything, the `test` job prints the
diff, and that reformat belongs in this MR.
