---
name: rig-ci
description: Use when editing rig's `.gitlab-ci.yml` or `scripts/ci/`, adding a top-level source directory, touching the deploy gate or anything that changes the runtime binary's bytes, bumping the Rust toolchain, changing the release binaries or `install.sh`, or debugging a red or skipped rig pipeline.
---

# Rig CI, release and deploy

The scripts carry their own reasoning in header comments: read `scripts/deploy-gate.sh`,
`scripts/check-rust-toolchain.sh`, `scripts/ci/rust-checks.sh` and
`scripts/ci/commit-version.sh` before changing what they guard. This skill keeps the rules
that cost a red `main` or a needless production restart to learn.

## Build triggers

- Build, publish, version and deploy jobs run only when a path in the `.rig-code-paths`
  anchor changes. A new source directory goes into that anchor, or changing it builds nothing.
  `docs/`, `hub/`, `.agents/`, `.slopkit/` and Markdown stay out, so a docs MR builds no
  binaries and deploys nothing. `publish-npm` has its own narrower list.
- A job that `needs:` a gated job takes the same gate, or the pipeline fails with
  `'x' needs 'y' but 'y' does not exist`. The root `wait`, `wait_review` and `stop_review`
  repeat the gate for that reason; `wait` marks `deploy` as `optional: true`.
- A manual (web) pipeline has no push event, so `changes` evaluates true: that is how an
  operator forces a full run. Schedules are excluded from every build job: a schedule is the
  daily `kit:` maintenance run, not a release.
- Pin the Push deploy component to `@main`, not `@latest`.

## CI shell lives in `scripts/ci/`

`.gitlab-ci.yml` holds no multi-line shell: a job calls a script under `scripts/ci/`, sourced
(`. scripts/ci/…`) when its effect on the job shell must outlive it (an export a later step
reads, or an `exit 0` that ends the job before the next step), and run with `bash` otherwise.
That keeps CI shell where shellcheck reads it. `gitlab-ci/shellcheck` and
`gitlab-ci/no_heredocs` have no entry in `.protector/expect.nix`, so a block scalar added
back to the YAML fails the protector gate.

## Version bump

`set-version` / `commit-version` bump `VERSION` (mirrored in `package.json` and
`client/package.json`) on every code-path push to the default branch. `commit-version`
rebases onto the fetched branch tip before pushing, because a docs commit can land while the
pipeline runs; a plain `git push` loses the bump. CI runs Bun scripts with `bun run`, never
`bunx` (the official installer may omit it).

## Deploy gate and reproducible runtime

- `deploy` runs on every code-path push, and `scripts/deploy-gate.sh` skips the rollout
  when the runtime image (runtime binary + `Dockerfile` + `deploy.nix`) is byte-identical to
  the live one. Docs, CLI, layer and release-only commits restart no session.
- The gate writes `deploy-image.env` and `deploy` sources it with `set -a`. Keep that source:
  without it every push restarts the runtime. `scripts/test-deploy-gate.sh` (job
  `deploy-gate`) guards the handoff.
- The skip works only while the runtime build is reproducible: remapped paths in
  `scripts/build-runtime-musl.sh`, `gzip -n` and `MBX_SHARE_OUT_DIR=0`. The release version is
  compiled in, so a release that builds the runtime restarts the relay. Nothing in CI compares
  two builds, so an embedded path or a non-deterministic step shows up only as an
  unexpected rollout.

## Rust toolchain and the `test` job

- One stable release, pinned in `rust-toolchain.toml` and shared with every SlopKit Rust repo.
  To bump it, change every place `scripts/check-rust-toolchain.sh` lists in the same commit,
  plus the rust-overlay rev there when the release is newer than the pinned overlay. A new
  place that picks a compiler goes into that script's list. Why stable, not nightly:
  `docs/superpowers/research/2026-10-09-rust-nightly-toolchain-pin.md`.
- `scripts/ci/rust-checks.sh` lints both workspaces (`rig-cli`, `runtime-rs`) before it tests
  either. Keep the two passes in that order: with one loop a `rig-cli` lint failure hid that
  `runtime-rs` tests never compiled (job 74974).
- Test binaries run through `scripts/test-runner.sh` (cargo's Linux `runner` in
  `.cargo/config.toml`): `TMPDIR` is a directory in `/dev/shm`, removed when the binary exits.
  Temp files cost memory, so keep fixtures small and never pull a real image in a test;
  `rig-runtime`'s `test_state` points `RIG_USER_CONFIG` at a repository that refuses connections.
- Compiles go through `mbx` (mr boxington) against the cache server in namespace
  `slopkit/rig`; merge requests read with the group's `MBX_CACHE_TOKEN`, protected branches
  write with `MBX_CACHE_WRITE_TOKEN` (`scripts/ci/mbx-env.sh`). Locally prefer `mbx build`,
  `mbx clippy`, `mbx test` over bare `cargo`. `scripts/install-mbx.sh` installs the static
  musl client, because a glibc binary cannot start on NixOS. Design:
  `docs/superpowers/specs/2026-11-20-rust-compilation-cache-design.md`.
- The repo-root devenv puts `pkgs.stdenv.cc` next to `rust` on Linux only (host proc-macros
  need a linker; on darwin it would shadow Apple's toolchain). The `rig` session root has no
  cargo or C compiler, so clippy there stays CI-only.

## Release binaries and `install.sh`

- Release targets: `rig-linux-x64`, `rig-linux-arm64` (static musl), `rig-darwin-arm64`,
  `rig-darwin-x64`, all cross-built on the Linux `nix` runner, plus `install.sh`, uploaded to
  the generic `rig` package (`scripts/ci/publish-cli.sh`). Runtime archives go to
  `rig-runtime/<version>`.
- `install.sh` is served by the website (`slopkit/rig-website`) and `rig update` runs it.
  It changes nothing outside the user's `~/.local/bin`: it installs no system package and
  writes no loader symlink; when nix is missing it installs nix-portable there and uses
  nix-portable's bwrap.
- Bash scripts, `install.sh` included, start with `#!/usr/bin/env bash`.
- Cross-distro smoke tests run under QEMU with `scripts/test-rig-vms.sh` (by hand, not in CI).
  Do not run x86 closures on ARM through qemu-user/binfmt, and do not read a card without a
  `system` field as `x86_64-linux`.
