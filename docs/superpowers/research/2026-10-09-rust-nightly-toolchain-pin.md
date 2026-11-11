# Rust nightly pin for the CLI and the runtime

2026-10-09. One nightly date builds `rig-cli/` and `runtime-rs/` from CI, the
release scripts, devenv and `layers/rust`. The date and the numbers it produced
belong in the same change, so the measurement lives here too.

Measured on 2026-10-09, same host and same job for both toolchains. Verdict:
[back to stable](#verdict).

## The pin

`nightly-2026-10-08`: rustc 1.101.0-nightly (1d81eb4ad 2026-10-07), cargo
1.101.0-nightly (f3865b2a4 2026-09-29). The dist manifest names the same cargo
`0.102.0-nightly`; the `cargo -V` strings from the run are in the header table
below.

Nightly is a daily build, so "nightly" is not a version and the pin has to be a
date. 2026-10-08 and 2026-10-09 are both fully published (rustc, cargo, clippy,
rustfmt and rust-std for all four targets we cross-build). I pinned the previous
day on purpose: a nightly that has had a day to land in mirrors is the one an
hour-old `nix flake` resolution is least likely to miss. Nothing in the numbers
argues for moving to 2026-10-09; the verdict is on the whole idea, not the date.

## Where the compiler comes from

| Path | Before | After |
|---|---|---|
| `rust-toolchain.toml` (new, repo root) | no file; `runtime-rs/` had none and resolved whatever `cargo` was on `PATH` | `nightly-2026-10-08`, clippy and rustfmt |
| `rig-cli/rust-toolchain.toml` | `channel = "stable"`, no version, so rustup resolved 1.99.0 (b940084d7, 2026-09-28) at install time | the same pinned date |
| CI `test` job | `nix shell nixpkgs#cargo #rustc #clippy #rustfmt` from the runner's channel, no pin in the repo. The repo's own nixpkgs rev (`d2f6794`, 2026-08-30) ships 1.97.1 | rust-overlay `rust-bin.nightly."2026-10-08"` at overlay rev `4ca2963`, runner nixpkgs rev `d2f6794` |
| `scripts/build-rig-musl.sh`, `build-runtime-musl.sh`, `build-rig-darwin.sh` | `rust-bin.stable.latest.default` (1.99.0 today) from two unpinned flakes, so both refs re-resolved on every run | the pinned date, both flakes pinned to revs |
| `devenv.nix` | `pkgs.rustc` and `pkgs.cargo` from devenv-nixpkgs rolling (rev `256551e4`, 2026-08-26), which moves with the lock; no C toolchain, so a local `cargo check` died at the link step | the pinned date, rust-overlay at rev `4ca2963`, plus `pkgs.stdenv.cc` on Linux for host proc-macro links |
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

`scripts/check-rust-toolchain.sh` reads the date from its `places` list — eight files, the ones in
the table above plus `layers/rust`, named by `layers/rust/default.nix` — and fails when they
disagree, when a place loses its pin, when a `builtins.getFlake` reference is not one of the two
pinned revs, when a guarded file stops carrying the rust-overlay rev, or when that rev was cut
before the pinned date. It does not check which packages a shell contains, so the C toolchain
added to `devenv.nix` is outside its reach. CI runs the script as the `rust-toolchain-drift` job
on every MR that touches build paths, before anything compiles. It checks `.gitlab-ci.yml` for
its own invocation, so removing the wiring fails the job too.

Checked locally: the baseline passes, and a date edited out of line, a deleted
pin, a stale flake rev and a rev cut before the date each fail with the offending
file named.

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
stops at the point tests start), three runs each by default. Cold means an empty
`CARGO_TARGET_DIR`, warm means a primed one whose workspace sources are touched
before each run; `CARGO_HOME` stays warm in both.

The run below also measured the three cross builds CI ships. Their rows are one
cold run each, because a cross row is a toolchain download plus a full dependency
build and three of those would have added about two hours for a spread the
compiler does not drive. The previous toolchain's cross rows came from a worktree
at the merge base, where `scripts/build-*.sh` still shipped `stable.latest`:

```sh
git worktree add --detach /tmp/pre-change "$(git merge-base HEAD origin/main)"
bash scripts/measure-rust-toolchains.sh --cross-only --scripts-dir /tmp/pre-change --label current-stable
```

The temporary `rust-toolchain-compare` CI job that drove all of this was removed
after the run. The script is the interface; anyone re-running it should put the
job back for the duration.

### Results

One job, one runner, both toolchains back to back, 4 h 20 min of runner time.
Seconds, medians with the spread in brackets; three runs per host row, one per
cross row.

Host: `agentix`, Linux 6.18.53 (NixOS), x86_64, 8 CPUs. Runner
`Nix Runner (agentix, instance)`, tags `nix`, `k8s`.

| Toolchain | `rustc -V` | `cargo -V` |
|---|---|---|
| current stable | `1.99.0 (b940084d7 2026-09-28)` | `1.99.0 (5f94df478 2026-08-27)` |
| nightly-2026-10-08 | `1.101.0-nightly (1d81eb4ad 2026-10-07)` | `1.101.0-nightly (f3865b2a4 2026-09-29)` |

| Row | current stable | nightly-2026-10-08 | change |
|---|---|---|---|
| build rig-cli release cold | 397.02 [251.87, 533.61] | 308.32 [288.04, 341.86] | -22% |
| build rig-cli release warm | 66.96 [66.84, 73.55] | 104.45 [99.14, 117.32] | +56% |
| clippy rig-cli | 4.70 [4.52, 5.41] | 7.77 [7.68, 9.14] | +65% |
| test rig-cli | 17.96 [15.24, 18.42] | 17.50 [16.54, 17.69] | -3%, noise |
| build runtime-rs release cold | 646.20 [475.09, 662.17] | 942.60 [703.93, 1022.87] | +46% |
| build runtime-rs release warm | 83.36 [67.82, 94.52] | 127.45 [109.97, 138.17] | +53% |
| clippy runtime-rs | 9.97 [9.43, 10.10] | 27.52 [25.94, 27.54] | +176% |
| test runtime-rs | 36.36 [33.82, 39.88] | 76.02 [68.38, 91.96] | +109% |
| cross rig-cli musl x86_64 | 642.42 | 415.87 | -35% |
| cross runtime musl x86_64 | 691.73 | 930.50 | +35% |
| cross rig-cli darwin arm64 | 425.91 | 420.83 | -1%, noise |

The CLI is mixed and the runtime is not: every runtime row regressed well past
the 20% noise floor, and the runtime is the workspace CI rebuilds and ships most
often. The one clear nightly win is the CLI's cold release build, and the musl
cross build of the same binary. The cold rows also have the widest spread on both
toolchains, so read the medians, not the extremes.

Binary, the `rig-linux-x64` musl CLI from the same runs: 14,543,432 bytes on
stable, 14,600,912 on the nightly, 57,480 bytes larger (+0.4%). With
`opt-level = "z"` and thin LTO that is the number most likely to move, and it
moved in the wrong direction.

`Cargo.lock`: the pinned cargo rewrote neither lockfile. `git status --porcelain
-- '*/Cargo.lock'` and `git diff --stat` printed nothing after the run.

Boot numbers: not measured. `scripts/rig-cli-metrics.sh` ran inside the cross
rows, whose shells carry `gcc` and no `hyperfine`, so it reported "hyperfine not
found" twice. To fill that in, build the musl CLI and run it from a shell that
has hyperfine:

```sh
bash scripts/build-rig-musl.sh x86_64-unknown-linux-musl dist/measure/rig-linux-x64
nix --extra-experimental-features 'nix-command flakes' shell nixpkgs#hyperfine \
  -c bash scripts/rig-cli-metrics.sh dist/measure/rig-linux-x64
```

## Verdict

Back to stable, unless the project wants nightly for a reason the numbers cannot
see.

The pin itself is worth keeping: one date, one drift check, one rev per flake,
and a half-pinned tree now fails CI instead of surprising someone in a release
build. What the numbers do not support is this nightly's compile time. The
runtime regresses 46% cold, 53% warm, 109% on test compilation and 176% on
clippy, and its musl cross build is 35% slower. The CLI wins one row (-22% cold,
-35% on the musl cross) and loses warm builds (+56%) and clippy (+65%). Four
runtime rows against one CLI row, plus a 0.4% larger binary, is not a trade worth
making for a compiler we do not otherwise need.

Two caveats. The nightlies are development compilers and the cycle moves daily,
so this is one date, not a trend; 2026-10-09 or a later date may behave
differently, and re-running the protocol on one is cheap now. And the cross rows
have one run each, so their spread is unmeasured.

If the decision is to go back to stable, the follow-up is small but not zero: the
drift check matches a `nightly-<date>` token, so a stable pin (a version string
in the toolchain file, `stable.latest` in the Nix paths) means widening the check
to compare version strings. The pinned flakes and the job wiring stay as they
are.

## What is verified and what is not

Verified on the runner: the numbers above, and the `test` job green with the
pinned nightly on both manifests. That job printed `rustc 1.101.0-nightly
(1d81eb4ad 2026-10-07)`, `clippy 0.1.101 (1d81eb4ad9)` and `rustfmt
1.11.0-nightly`, ran `cargo clippy --all-targets -- -D warnings` and `cargo fmt
--check` clean, and passed both test suites, so nightly rustfmt wanted no reflow
and the newer clippy wanted no allowances.

Verified locally: the drift check (baseline plus four tamper cases), `bash -n` on
every script and on the CI job's shell blocks, the summarizer, and the argument
handling of the measurement script.

Not measured: boot time, and the spread of the cross rows. Both are noted above
with the command or the reason.
