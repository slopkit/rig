---
title: The test job proves the runtime-rs tests, and local has a linker
status: "status::draft"
kind: task
spec: operator-select-test-integrity
source_mr_iid: 39
split_from_mr_iid: 39
---
Read `.slopkit/specs/operator-select-test-integrity/SPEC.md` first.

## Starting point (verified against main at 79570c0)

Most of the spec's test fixes already landed on main while !38 was blocked:

- (1) `a_catalog_ref_create_realizes_and_records_the_image` (`runtime-rs/crates/rig-runtime-core/src/backends/nix.rs`) is a plain `#[test]`, no `.await`.
- (2) A shared `repo_config_lock()` plus `EnvVarGuard` live in `test_support` (`rig-runtime-core/src/lib.rs`); both `RIG_USER_CONFIG` writers take the lock.
- (3) The `sessions.rs` invariant comment now describes that lock.

Do not redo them. Confirm each with a read; if one has regressed, fix it in this MR and say so.

## Goal

Close what is left — the two items the spec deferred to delivery: (5) the test job's abort ordering, and (6) the local linker ceiling.

## Work

1. **Split clippy from test in the `test` job** (`.gitlab-ci.yml`, the manifest loop). Today one loop runs `clippy`, `fmt`, then `test` per manifest with `set -euo pipefail`, so a `rig-cli` clippy error kills the run before `runtime-rs` is compiled — which is exactly how job 74974 hid the `runtime-rs` test build the spec was written about. Run every `clippy` and `fmt` pass for both manifests first, then every `cargo test`. The spec marks this "landed only if trivial"; it is a loop reorder, so land it. Do not change what is linted or tested.
2. **Prove the current head.** The deliverable is a green `test` job on this MR's pipeline that shows the catalog-only test running. Quote the relevant line from this MR's job log in a comment. Until then the test has never executed in CI. If the job goes red for a pre-existing reason, report the failure with its log excerpt instead of claiming green.
3. **Raise the local ceiling to include a linker** (spec item 6). `cargo check --workspace` dies on `linker 'cc' not found` because proc-macro host binaries need a C linker; the `test` job gets one from `pkgs.gcc`, the devenv `packages` list does not. Add the C toolchain to `devenv.nix` for Linux, then verify `cargo check --workspace` succeeds in the devenv shell. If the sandbox image is not editable from this repo, record the missing-`cc` gap instead of pretending otherwise.
4. **State the ceiling accurately** in the MR note. Spec decision: "do not treat inspection as compilation." No unused-binding audit, `rustfmt` run, or per-file `rustc` syntax check may be written up as a build.

## Not in scope

- The picker behavior, the catalog fetch, and the pull-on-create path (MR !38).
- `publish.rs:230` `needless_question_mark` — already landed in `d9dbbad6`.
- The reviewer's task-plan drift (three-surface marker, `rowKey`, `object_prefix`/`cache_url` visibility, `load_catalog` usage). Tidy-up, not test soundness.
- Migrating off `RIG_USER_CONFIG` onto an `AppState.repositories` config seam. The shared lock is the spec's accepted floor; the seam is a future change.

## Done when

- `test` job: all `clippy --all-targets -- -D warnings` and `fmt --check` passes for `rig-cli` and `runtime-rs` run before either `cargo test`, and the job is green on this MR.
- The catalog-only test is visible in the green run's log.
- `cargo check --workspace` succeeds locally, or the missing-`cc` gap is recorded as a known environment limit.
- The MR note claims no local check the container cannot run.
