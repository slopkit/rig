---
title: The test job proves the runtime-rs tests, and local has a linker
status: "status::done"
kind: task
spec: operator-select-test-integrity
source_mr_iid: 39
split_from_mr_iid: 39
landed_mr_iid: 44
landed_sha: 80d2a62218863a7049576afd11156a57287aaffc
---
# Task: The test job proves the runtime-rs tests, and local has a linker

Read `.slopkit/specs/operator-select-test-integrity/SPEC.md` first. It is the
record of why this exists: the catalog-only test was never compiled by CI
because a `rig-cli` lint aborted the `test` job before `runtime-rs` was built.
This task closes the two items the spec deferred to delivery — the job's abort
ordering and the local linker ceiling — and proves both with the pipeline.

Landed as `80d2a62` (MR !44, `plan/test-job-proves-runtime-rs-tests`,
2026-11-02); the plan steps below are kept as the record of intent. What shipped
differs from the plan in one way, and it is worth naming: the plan's "Steps"
warned the pinned nightly date and both flake revs in `devenv.nix` must not
move, but by landing time the same file also carried `pkgs.stdenv.cc`. See
[As built](#as-built-80d2a62).

## Goal

One green `test` job on this MR that shows `runtime-rs` compiling and
`a_catalog_ref_create_realizes_and_records_the_image` running, plus a devenv that
can run `cargo check` locally so the next test-only fix is not CI-only work.

## Starting point (verified on the MR head)

Do not redo these; re-read them and say so if either regressed:

- `a_catalog_ref_create_realizes_and_records_the_image`
  (`runtime-rs/crates/rig-runtime-core/src/backends/nix.rs:462`) is a plain
  `#[test]`, no `.await`, and its doc comment names the `block_on` hazard.
- A shared `repo_config_lock()` + `EnvVarGuard` live in `test_support`
  (`rig-runtime-core/src/lib.rs`); the test takes the lock, and `sessions.rs`
  takes it around its `RIG_USER_CONFIG` window. The `sessions.rs` comment
  describes that lock.
- `publish.rs:230` `needless_question_mark` is fixed in `d9dbbad6`.

## What the code does today

- The `test` job (`.gitlab-ci.yml:285-318`) enters a `nix shell` with
  `pkgs.rust-bin.nightly."2026-10-08".default` and `pkgs.gcc`, then under
  `set -euo pipefail` runs one loop over `rig-cli/Cargo.toml` and
  `runtime-rs/Cargo.toml`: `cargo clippy --all-targets -- -D warnings`,
  `cargo fmt --all -- --check`, `cargo test`. First failure ends the job, so
  `rig-cli` clippy red means `runtime-rs` is never compiled in that run — job
  74974.
- Both lints are independent of the other manifest's build. A lint pass for
  `rig-cli` warms the cargo cache for `rig-cli` only (`CARGO_TARGET_DIR` is the
  same for both, so each manifest gets its own target dir internally).
- The test job builds with `cargo test` (not `--all-targets`); extra test-only
  code is still compiled by `--all-targets` clippy, so the two together cover
  tests.
- The devenv root (`devenv.nix:39-52`) lists `pkgs.git nodejs_22 bun direnv` and,
  on Linux, `bubblewrap qemu xorriso e2fsprogs openssh curl rust`. There is no
  `cc`/`gcc`/`stdenv.cc`, so host proc-macro builds in a `cargo check` fail at
  the link step with `linker 'cc' not found`. The `test` job does not have this
  gap because it passes `pkgs.gcc`.
- `scripts/check-rust-toolchain.sh` (`places` at :36-45, `flake_files` at
  :52-59) greps those files for the toolchain date and the two revs. It does not
  check which packages a shell contains, so a `cc` addition to `devenv.nix` or to
  the `test` job's `${…}` list cannot trip it — provided the pinned date and revs
  are not touched.
- `.rig-code-paths` already lists `devenv.nix` and `.gitlab-ci.yml`, so editing
  either triggers the `test` job on this MR's pipeline.
- This agent container is a `rig` session root: `cargo`, `nix`, `cc` and `gcc`
  are all absent from PATH. Local execution of the job or a devenv shell is not
  available from here.

## Steps

1. **Reorder the manifest loop in `.gitlab-ci.yml`**, replacing the single loop
   (lines ~307-312) with two:

   ```bash
   for manifest in rig-cli/Cargo.toml runtime-rs/Cargo.toml; do
     echo "lint: $manifest"
     cargo clippy --manifest-path "$manifest" --all-targets -- -D warnings
     cargo fmt --manifest-path "$manifest" --all -- --check
   done
   for manifest in rig-cli/Cargo.toml runtime-rs/Cargo.toml; do
     echo "test: $manifest"
     cargo test --manifest-path "$manifest"
   done
   ```

   Same commands, same flags, same manifests — only the order changes. Effect:
   every lint verdict lands in the log before either test build, so a `rig-cli`
   lint failure no longer hides whether `runtime-rs` compiles. The job still
   aborts on the first failure; splitting the job into parallel jobs is not part
   of this task (it changes `needs` and the `deploy` gate for no test-soundness
   gain).

2. **Add the C toolchain to `devenv.nix`.** In the
   `lib.optionals pkgs.stdenv.hostPlatform.isLinux [ … ]` block, add
   `pkgs.stdenv.cc` next to `rust`. `pkgs.stdenv.cc` is the package the musl and
   darwin build scripts already use for "host cc for build scripts /
   proc-macros" (`scripts/build-rig-musl.sh:55`), so it matches the toolchain CI
   builds with. Linux-only: on darwin devenv already gets the Apple toolchain,
   and adding a nixpkgs `cc` there would shadow it. Do not touch the pinned
   nightly date or either flake rev in that file.

3. **Prove it on this MR.** Push steps 1-2, wait for the `test` job, and quote
   the evidence from its log in a comment on this MR:
   - the `lint: runtime-rs/Cargo.toml` line, showing the lint pass is not gated
     behind `rig-cli`'s test build;
   - the `test: runtime-rs/Cargo.toml` line;
   - the `running <n> tests` line for the `rig-runtime-core` binary and one
     `a_catalog_ref_create_realizes_and_records_the_image` `... ok` line.

   If the job is red, quote the failing excerpt and its job id, say which change
   (reorder or `cc`) it came from, and do not report green. Keep the reorder even
   if a pre-existing failure lands in the new order: the reorder is what makes
   the failing half visible.

4. **Record the local ceiling honestly** in the MR note:
   - Before this MR: no linker in the dev shell, so `cargo check --workspace` and
     `cargo clippy` were CI-only; `rustfmt` plus per-file `rustc` syntax checks
     were the local ceiling, and inspection is not compilation.
   - After: the devenv shell provides `cc`, so `cargo check --workspace` (and
     clippy) are runnable locally. Note which shell that means — the repo-root
     devenv per `docs/adr/2026-09-01-root-devenv-dx-only-adr.md` — and that the
     `rig` session-root container this MR was written in still has neither cargo
     nor nix, so the devenv fix helps a developer checkout, not the agent sandbox.
   - No claim that any local compile ran from this session.

## Out of scope

- The picker, the catalog fetch, the pull-on-create path (MR !38).
- `publish.rs:230` — landed in `d9dbbad6`.
- The reviewer's task-plan drift (three-surface marker, `rowKey`,
  `object_prefix`/`cache_url` visibility, `load_catalog` usage).
- Migrating off `RIG_USER_CONFIG` onto an `AppState.repositories` config seam.
- Splitting `test` into separate lint and test jobs, or otherwise changing the
  CI job graph.
- Adding a C compiler to the agent session root (`layers/rust` or a new layer):
  it is a bigger change than the spec asks for and would grow every session image.

## Done when

- The `test` job runs every `clippy --all-targets -- -D warnings` and
  `fmt --check` for `rig-cli` and `runtime-rs` before either `cargo test`.
- The `test` job on this MR is green, and a comment quotes the `runtime-rs` test
  build and the catalog-only test from that job's log.
- `devenv.nix` provides `cc` on Linux; `cargo check --workspace` is runnable in
  the devenv shell.
- The MR note states the local ceiling before and after, makes no claim of a
  local compile performed in this session, and records the agent-container gap if
  the devenv is not reachable from here.

## Risks

- **A long `cargo test` run on a cold cache.** The reorder makes the first
  `cargo test` wait for both lint passes; the job is already cold-cache-unfriendly
  (`CARGO_HOME`/`CARGO_TARGET_DIR` persistence is best-effort on shared runners).
  Not a correctness risk.
- **`pkgs.stdenv.cc` pulls a bigger closure into the dev shell.** Acceptable: it
  is what the build scripts already use, and the alternative is CI-only clippy.
- **A pre-existing red test surfaces now that the half is visible.** That is the
  intended outcome. Report it; do not fix unrelated tests inside this MR unless
  the failure is the catalog-only test itself.

## As built (80d2a62)

Landed on `main` via MR !44. Two files, nine added lines:

- **`.gitlab-ci.yml` `test` job.** One loop became two. The first runs
  `cargo clippy --manifest-path <m> --all-targets -- -D warnings` and
  `cargo fmt --manifest-path <m> --all -- --check` for `rig-cli/Cargo.toml` and
  `runtime-rs/Cargo.toml`; the second runs `cargo test` for both. The per-iteration
  log line changed from `quality: <manifest>` to `lint: <manifest>` and
  `test: <manifest>`, so the quoted evidence the plan asks for is greppable. A
  comment above the first loop names job 74974 as the reason.
- **`devenv.nix`.** `pkgs.stdenv.cc` added inside the
  `lib.optionals pkgs.stdenv.hostPlatform.isLinux [ … ]` block, below `rust`,
  with a comment giving the failure it fixes (`linker 'cc' not found`).

The job still aborts on the first failure and is still a single job: every lint
verdict now lands before either test build, but a `runtime-rs` lint failure still
prevents the `rig-cli` test run. Splitting the job was out of scope and stayed
out.

**What this does not close.** The agent session container still has neither
`cargo` nor `nix`, so an agent sandbox cannot run `cargo check` even with the
devenv fix in place; and the local ceiling for an agent was, and remains, no
compile at all — `rustfmt` plus per-file `rustc` syntax checks. The devenv change
helps a developer checkout, which is the repo-root devenv of
[`../../../docs/adr/2026-09-01-root-devenv-dx-only-adr.md`](../../../docs/adr/2026-09-01-root-devenv-dx-only-adr.md);
it is not a session-root layer and does not change what an agent gets.

### Docs still to update

- `AGENTS.md` § *CI build triggers* describes the build/publish/deploy gate but
  not the `test` job's lint-then-test ordering. A human may want one sentence
  there: all clippy and fmt passes run before either `cargo test`, so a lint
  failure never hides whether the other workspace compiles. `AGENTS.md` is
  off-limits to this role.
- No spec owns the `test` job, so this section is the only record of the reorder.
