# Catalog picker tests are sound, and the test job proves it

Status: draft (kit::spec). Scope: the follow-on work on the
`operator-select` picker (MR !38). The picker ships a catalog-only create path
whose tests are the only coverage of that path, and those tests are currently
unsound in three ways and have never been compiled by CI. This spec fixes the
tests and the CI blind spot that let them through, so "the tests pass" is a
claim the pipeline has actually checked.

Context: MR !38 (`task/operator-select-picker-catalog`) is blocked at
`status::blocked` on reviewer findings that are all test-only and small; the
developer reports the red `test` job it was blocked for was already repaired in
`d9dbbad6`. The defects below are what a human pasted back as "these bugs",
grounded against the branch head (`824fefb8`) and the raw job logs.

## Problem

The new catalog-only create test (`a_catalog_ref_create_realizes_and_records_the_image`)
is the sole coverage of the pull-on-create path, and it is wrong three ways.
Two of the three fail only at runtime under conditions CI has not yet reached,
which is why they survived review rounds.

1. **`block_on` on a tokio worker panics.** The test at
   `runtime-rs/crates/rig-runtime-core/src/backends/nix.rs:452` is
   `#[tokio::test] async fn` and calls `backend.resolve_image_outputs(&reference)`
   directly. That call reaches `crate::core::async_rt::block_on` at
   `runtime-rs/crates/rig-core/src/registry/pull.rs:260`, which calls
   `Runtime::block_on` on the process-wide runtime. Calling `block_on` from
   inside a tokio worker is the hazard the file's own doc at
   `backends/nix.rs:73` names: "Resolution shells out to `nix` and uses
   `block_on` internally, so it must run off the tokio workers: building a
   runtime inside a runtime panics." Production wraps the same call in
   `tokio::task::spawn_blocking`; the test bypasses it. The test body has no
   `.await`, so tokio buys nothing. Every other `block_on`-reaching test in the
   repo is a plain `#[test]`.

2. **`RIG_USER_CONFIG` is raced across parallel test threads.**
   `backends/nix.rs:484` (new) sets `RIG_USER_CONFIG` for its span to point
   `load_user_repositories()` at a temp config, then restores it.
   `sessions.rs:1591` sets the same variable around a `tokio::time::timeout`
   with a 60 s bound. Both tests live in the `rig-runtime-core` test binary,
   which cargo runs on parallel threads, and nothing serializes them
   (`grep -rn "serial_test|#\[serial\]"` finds nothing). The save/restore
   narrows each window but does not close it.

3. **A comment asserts an invariant that is now false.** `sessions.rs:1581-1582`
   says "No sibling test in this binary pulls an image, so nothing else reads it
   concurrently." That was true when written; the new test makes it false. The
   comment now documents a guarantee nobody enforces, which is how the race in
   (2) read as safe.

Separately, **CI has never compiled the tests it would need to catch (1) and
(2).** `.gitlab-ci.yml` runs, under `set -euo pipefail`, for each of
`rig-cli/Cargo.toml` then `runtime-rs/Cargo.toml`:
`cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, `cargo test`.
The `test` job aborts at the first failure, so the `needless_question_mark`
clippy error at `rig-cli/src/registry/publish.rs:230` in job 74974 killed the
run before `runtime-rs` was ever built. The fix commit `d9dbbad6` has no `test`
job against it; the only jobs for that commit are build/deploy/preview, which do
not run clippy or the test suite. So the current head's tests are unverified,
not passing.

Finally, the local development ceiling is too low to catch any of this. The
developer container has no C linker: `cargo check --workspace` fetches and
compiles dependencies, then fails on `linker 'cc' not found`, because building
proc-macro host binaries needs a C linker the container lacks. The `test` job
gets one from nix (`pkgs.gcc`); the sandbox does not. Local feedback is
therefore `rustfmt` plus per-file `rustc` syntax checks, and clippy is
CI-only — so a clippy break is only discoverable by pushing.

## Solution

Test soundness first, then close the CI blind spot, then the local one. No
behavior change to the picker itself.

1. **Make the catalog-only test a plain test.** Change
   `#[tokio::test] async fn a_catalog_ref_create_realizes_and_records_the_image`
   at `backends/nix.rs:452` to `#[test] fn` (drop `async`). The body has no
   `.await`, and a plain test thread is the documented place for `block_on`.
   Audit the other new tests for the same shape: any new `#[tokio::test]` that
   transitively reaches `block_on` becomes a plain `#[test]`.

2. **Serialize the two `RIG_USER_CONFIG` writers.** Give both tests a shared
   guard and take it around the env write, so the 60 s window in `sessions.rs`
   cannot overlap the new test. Prefer a test-only config seam over the process
   environment: `AppState.repositories` already proves the repository list can
   be injected without touching global state, and the seam sidesteps the
   parallel-binary problem entirely. If the seam is too large for this change,
   a shared `static Mutex<()>` (one per test binary, visible to both `mod tests`)
   is the acceptable floor. Do not rely on save/restore alone.

3. **Fix or delete the stale invariant comment.** `sessions.rs:1581-1582` must
   describe the real serialization (whichever mechanism from (2) lands), or go
   away if the seam removes the shared global. A comment that states a
   false guarantee is worse than none.

4. **Add the audit result to the record, not just the transcript.** The
   developer's inspection that every `let (url, hits)` / `let (first, first_hits)`
   binding in the new tests is used (`_hits` where not) is not a substitute for
   compilation and should not be cited as one. Either the `test` job compiles
   these tests (the point of (5)) or the claim does not hold.

5. **Make the test job's abort behavior explicit, and prove the current head.**
   Confirmed in CI that the `test` job must run to completion for the
   `runtime-rs` half to be exercised at all. The concrete deliverable is a
   green `test` job against the branch head after these fixes, not an argument
   that the earlier one "was already fixed". Note in the MR that until that
   job is green, the catalog-only test has never executed. (If the ordering of
   the manifest loop is itself a problem — a `rig-cli` lint hiding a
   `runtime-rs` test failure — a follow-up to run both clippy passes before
   either test pass is in scope to *propose*, not to land here.)

6. **Raise the local ceiling to include a linker, or state the ceiling
   honestly.** The sandbox must build host proc-macros to run `cargo check`
   or clippy. Options: add `cc`/`gcc` to the developer image, or have devenv
   provide it, so `cargo check --workspace` and `cargo clippy` work locally.
   If that is not happening this cycle, the developer note must say the local
   ceiling is rustfmt + per-file syntax checks and that clippy is CI-only —
   not imply a local check ran.

## Delivery shape

- Size: small.
- Shape: single `kit::task` MR, fixing (1)-(3) plus whatever of (5) the
  pipeline needs to go green; (6) is an environment change tracked alongside
  if the sandbox is ours to edit, otherwise a recorded constraint.
- Rationale: the code change is two test edits and a comment. It is not an
  epic: one coherent change — "the catalog-only test is sound and CI has run
  it" — provable on one green `test` job. (4) and (5) are record-keeping in
  the same MR, not separate work.

## Acceptance

- `a_catalog_ref_create_realizes_and_records_the_image` is a plain `#[test]`
  with no `.await`; it still asserts the realized root path and the recorded
  `images` row.
- The two `RIG_USER_CONFIG` writers cannot overlap: either a shared guard
  serializes them, or neither touches the process environment (config seam).
  A test proving the overlap cannot occur (or the seam removes it) is present.
- The `sessions.rs:1581-1582` comment matches the shipped mechanism, or is
  deleted.
- The `test` job runs `cargo clippy --all-targets -- -D warnings` and
  `cargo test` for **both** `rig-cli` and `runtime-rs` against the branch head,
  and is green. The catalog-only test appears in that run.
- No claim of a local compile/check that the container cannot make; the MR note
  states the local ceiling accurately.
- If the sandbox gains a linker, `cargo check --workspace` succeeds locally;
  otherwise the missing-`cc` constraint is recorded as a known environment gap.

The last item was decided by the landings below: the linker went into the
**repo-root devenv**, which is monorepo DX only
([`../../docs/adr/2026-09-01-root-devenv-dx-only-adr.md`](../../docs/adr/2026-09-01-root-devenv-dx-only-adr.md)),
so it is neither option — a developer checkout builds, a session root still
does not. The gap stays open for the sandbox.

## Decisions

- **Test-only change; no picker behavior.** The picker, the catalog fetch, and
  the pull-on-create path are not in question. This spec touches tests, one
  comment, and CI/observability of the test job.
- **Prefer the config seam over a mutex.** The process environment is the wrong
  seam for repository config, and `AppState.repositories` already demonstrates
  the better shape. A `static Mutex` is a fallback, not the goal.
- **"Green test job" is the acceptance, not "the fix looks right".** The
  reviewer's blocker and the developer's note both turn on the fact that CI has
  not executed the test. The only evidence that closes it is a run that did.
- **Do not treat inspection as compilation.** The unused-variable audit is
  useful but not a build; it is recorded as such.

## Out of scope

- The picker feature itself (tracked by `.slopkit/specs/operator-select/SPEC.md`
  and MR !38).
- The `Ok(..?)` / `needless_question_mark` fix at `publish.rs:230` — already
  landed in `d9dbbad6`; this spec only requires that CI compile it.
- Task-plan drift noted by the reviewer (the three-surface marker and `rowKey`
  field that did not ship; `object_prefix`/`cache_url` `pub` with no external
  caller; `load_catalog`/`load_catalog_async` used only by their own tests).
  Worth a tidy-up, not part of the test-soundness fix.
- Reordering the CI manifest loop to separate clippy from test — proposed in
  (5) for a follow-up, but landed anyway in `80d2a62` (MR !44) because it is
  nine lines. The `test` job now runs both clippy/fmt passes before either
  `cargo test`, and `devenv.nix` carries `pkgs.stdenv.cc`. The record of what
  that did and did not close is
  [`../plans/tasks/test-job-proves-runtime-rs-tests/plan.md`](../plans/tasks/test-job-proves-runtime-rs-tests/plan.md)
  § *As built*.
- The operator agent itself and its publication.
