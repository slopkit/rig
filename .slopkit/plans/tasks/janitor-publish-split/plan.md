---
title: publish.rs becomes a module per reason to change
status: "status::draft"
kind: task
spec: janitor-publish-split
source_mr_iid: 102
split_from_mr_iid: 102
mr_iid: 102
---
# Task: publish.rs becomes a module per reason to change

**Outcome:** a change to how a layer's source tree is found, fetched, synthesized, archived or hashed lands in `registry/layer_source.rs` (565 code lines) that names nothing about cards, closure sizes or the publish flow; a change to how a closure's size or the binary-cache upload is computed lands in `registry/cache_sync.rs` (306 code lines); and `registry/publish.rs` keeps the publish flow, card shaping, repo removal and the CLI surface at the addresses it has today, so no file outside `registry/` changes.
**Spec:** `.slopkit/specs/janitor-publish-split/SPEC.md` — Solution, Implementation Decisions, Testing Decisions.

## Problem and evidence

`rig-cli/src/registry/publish.rs` was 2814 lines when this task was written; the test module started at 2083, so 2082 code lines in one file. Its own `// ---` banners already mark four unrelated reasons to change, and the two largest blocks have no direct tests.

The layer-source block (banners at 608 and 1150) holds `archive_layer_flake`, `validate_layer_flake`, `check_layer_imports`, `existing_layer_source`, `prefetch_locked_layer_input`, `assert_reconstructable`, `materialize_layer_source` and `resolve_layer_source`: 540 lines of filesystem, `tar` and nix. The tests touch it only through `push_layer`'s four rejection messages, `assert_reconstructable`'s trigger case, two argv builders, and the two import-escape cases. Nothing asserts what `resolve_layer_source` chooses, what `archive_layer_flake` produces, or what the cache upload overwrites; those are the three behaviours a change there would break silently.

The closure-size and cache-sync block (banners at 391 and 515, through 607) holds the narinfo walk, the incremental size assignment, the pull units and `sync_binary_cache_to_s3`. One test covers `assign_incremental`, one covers `cache_file_overwrites`; the upload itself is covered by neither.

Everything else is 1300 lines of publish flow, card objects, and `repo remove`, sharing the file with the two blocks above, so a change to tag authority and a change to nix prefetch open the same 2800-line diff. The file took 30 commits in ninety days. `avatar_file` lived here as well as in `card_build.rs` until !101 — the shape a file with no internal boundary produces.

Exactly two files import from this module: `cli/commands/publish.rs` (the publish surface) and `cli/commands/repo.rs` (the repo-remove surface); they import 14 names between them. So a split that keeps the addresses changes nothing outside `registry/publish.rs`, and a caller edit anywhere else means the split broke its own promise.

The spec's line map was measured on a 2787-line file. Every number after line 363 is 27 higher in the tree this plan was written against, because the card section grew after the survey; the boundaries are where the banners are, the offsets are not to be trusted.

## What changed under the task

`main` did not stand still. `c9b84fb refactor: janitor-layer-source` landed the layer-source extraction while this task was open: `registry/layer_source.rs` became a public sibling module with its own tests, `registry/test_support.rs` grew the `TempTree` fixture, and `registry/publish.rs` stayed a file at 2406 lines with 27 tests. That is the same extraction this task planned for the first block, so the task kept it, re-applied its own cache extraction to the newer `publish.rs`, and gave the cache block the same sibling shape instead of restoring the `publish/` directory written above.

Two consequences a reader should not have to infer:

- The layer-source code in this MR is `main`'s, unchanged apart from a `#[derive(Debug)]` the new tests need. The MR adds six tests beside it.
- `publish` re-exports `SyncedCache`, because `cli/commands/publish.rs` imports it from there. With that re-export both caller files are byte-identical to the merge base.

## In scope

- `registry/cache_sync.rs` takes the narinfo walk, the incremental sizes, the pull units and the upload, with the tests that describe them.
- `registry/layer_source.rs` gains tests for the three outcomes of source resolution, the archive's determinism, and the refused synthesis. Its code stays as `main` wrote it.
- `registry/publish.rs` stays a file and keeps the publish flow, card shaping, `repo remove` and the CLI surface.
- Every name the two caller files import as `crate::registry::publish::<name>` stays reachable at that path. Names only the publish flow used move to `cache_sync` as `pub(crate)` and stop being reachable through `publish`.
- Every pre-existing test keeps its name and its assertions; only its module path and `use` lines change.
- The existing error strings, card fields, tag rules and CLI flags, unchanged down to the wording.

## Out of scope

- Any change in what publishing does. No new flag, card field, dependency, crate or file format.
- Rewriting `publish_image_with_client`, or any other body the move displaces.
- Moving card shaping or `repo remove` out of `publish.rs`. Each has one caller today; moving them is taste, not structure.
- Testing the network half of the locked-input fetch, or building a stub repository to drive a publish end to end.
- Anything in `runtime-rs` or `rig_core`.

## Risks and unknowns

- **The file moved under this task, twice.** `c9b84fb` split the layer source out; `main` then changed the publish flow and the test module for digest addressing (0.5.x). The branch carries one conflict in `publish.rs`, where the deletion of the moved cache tests meets `main`'s edits elsewhere in the same test module. Repairing it means keeping those tests in `cache_sync` and merging `main`'s newer publish code, which is the developer lane; the MR says so rather than claiming a mergeability it does not have.
- **An inventory that no longer exists.** The 44-name check was taken over every `pub` in the file. What matters is the union of names the two caller files import from `publish`, 14 today. Quote that list before and after; the diff is empty because `publish` re-exports `SyncedCache`. Names no caller imports are `pub(crate)` in `cache_sync`, and losing one breaks nothing that compiles, so that caller inventory is the guard, not the compiler.
- **One backward edge.** `cache_sync` imports `log` from `publish` (a three-line stderr helper) while `publish` imports the cache functions. A second backward edge means the boundary is wrong. The check is `rg -n 'use crate::registry::publish' rig-cli/src/registry/cache_sync.rs`; a shared logging module would be the repair, and it is not worth a module while one helper is all they share.
- **A characterization test that passes for the wrong reason.** One archive of one tree proves nothing about determinism, and a test that only asserts a `sha256-` prefix passes whether or not the tar flags survive. Each new test must be shown red against a deliberately inverted implementation before it counts.
- **A test that needs nix, and a suite that must still run without it.** `archive_layer_flake` and `prefetch_locked_layer_input` resolve `nix`; the archive path also runs system `tar`. The CI `test` job runs on a nix-tagged runner inside `nix shell`, so both are present there; a developer checkout may have neither. The check is a `cargo test` run on the developer's machine and the test names in the CI log; the fallback is a printed skip when nix cannot be resolved, which still lets the CI run be the guard.
- **Determinism can regress without any test noticing.** A republished layer whose bytes move would churn the cache, and nothing downstream fails. The determinism test is the only guard, so its red demonstration is part of the work, not a formality.
- **A step rewords an error.** `"cannot publish a flake archive"`, `"could not fetch its locked input"`, `"source directory is missing"` and `"missing flake.nix"` are asserted or documented. The check is the same `rg` before and after, and `git diff -M` on the lines; a step that has to touch one is out of scope and stops there.
- **The spec overstates the integration coverage.** `rig-cli/tests/cli_publish.rs` and `cli_remove.rs` assert argument errors and a missing-credentials message; neither constructs a repository, so nothing drives `publish` or `push_layer` end to end in CI. The split's equivalence rests on the unit suite, the caller inventory and the untouched strings, and the MR must say so rather than imply a publish ran.

## Dependencies

!101 landed before this MR: `avatar_file` moved to `registry/avatar.rs` and `publish` imports it from there. Nothing else in flight constrains this: no schema, no runtime API, no other file. `main`'s later publish changes are the rebase cost named in Risks.

## Approach

Keep the caller addresses. `layer_source` and `cache_sync` are public sibling modules under `registry/`, and `publish` re-exports the one moved name the CLI imports (`SyncedCache`), so `cli/commands/publish.rs` and `cli/commands/repo.rs` compile untouched. Keeping callers still is what makes "this was structural" checkable: an edit to a caller is a lost name, not a cleanup.

Split by reason to change, following the banners that are already there. Closure sizes and the cache upload are one concern (what the repo will hold, how big it is, what gets uploaded); the layer-source block is another (how a tree is found, fetched, synthesized, archived and hashed). Card shaping and `repo remove` stay in `publish.rs`: each has one caller and the seam between them and the flow is a call, not shared state.

Characterization first, in its own commit. Tests written after a move describe the moved code, so they cannot tell a reader whether the move changed anything; tests written before it can. The cache upload's overwrite rule is observed against the stub S3 the tests already build, so the seam is the one the code has and no trait is invented.

One MR, ordered commits: the characterization tests; the cache extraction; the tests beside their code. The spec's Migration order made each step its own `kit::refactor` MR; this plan keeps the order and drops the MR boundary, because the steps are cut-and-paste moves with no behaviour to review separately and four extra loops buy nothing. The cost, named in Risks, is that concurrent work rebases once against the whole change instead of once against an empty move.

Tests follow the code. The one fixture both sides need, `TempTree`, already lives in `registry/test_support.rs` and stays there for all three modules; a copy per module is exactly the failure this task exists to prevent.

Rejected: retyping the moved code (hides the move and is how an error string changes by accident); a shared helper module for the two crossings (one function each, and a util module would hide the seam); moving the test module into a parallel directory tree before the code moves (the tests would change path twice).

## Acceptance criteria

- A reviewer changing how a layer's source tree is resolved, prefetched, synthesized, archived or hashed reads `registry/layer_source.rs` (565 code lines) and finds no card field, no closure size, no S3 upload, no tag rule and no `publish_image` in it.
- A reviewer changing how a closure's size or the cache upload is computed reads `registry/cache_sync.rs` (306 code lines), and nothing about layer sources appears in it.
- `registry/publish.rs` holds the publish flow, card shaping, repo removal and the CLI surface, and no file outside `registry/` changes in this MR.
- Every name the two caller files import as `crate::registry::publish::<name>` is reachable at that path afterwards, and no moved name gains a second caller-facing address.
- Every test that exists before the split still runs under the same test name with the same assertions.
- A change to which of the three layer-source outcomes wins, to the archive's determinism, or to the cache upload's overwrite rule fails a test that names the behaviour it broke, on its own, without failing an unrelated publish-flow test.
- No CLI output, error message, card field, tag rule or exit code differs; `rig publish`, `rig publish --all` and `rig repo remove` read as they do today.
- Every commit in the MR leaves `rig-cli` building, lint-clean and test-green, so a bisect lands on a working tree.

## Proof

- `cargo fmt --manifest-path rig-cli/Cargo.toml --all -- --check`, `cargo clippy --manifest-path rig-cli/Cargo.toml --all-targets -- -D warnings`, `cargo test --manifest-path rig-cli/Cargo.toml`. Quote the `test result:` line for the lib target and for each integration binary that runs. CI's `test` job runs the same three, so the green pipeline is the durable record.
- The caller inventory, taken once on the merge base and once on the final tree: every name in the `use crate::registry::publish::{…}` lists of `cli/commands/publish.rs` and `cli/commands/repo.rs`, `sort`ed and de-duplicated. 14 names both times, diff empty; quote both lists.
- `cargo test --manifest-path rig-cli/Cargo.toml --lib -- --list | sed 's/.*:://' | sort` before and after: 32 names become 38, the six new ones all from `layer_source`, so a test cannot be lost in the shuffle and a dropped one cannot hide behind an added one.
- `git diff -M` on the extraction commit: the moved lines unchanged, additions limited to the `mod`, `use` and re-export lines, and no error string touched.
- `wc -l` for the three files, plus code lines with the test module excluded: 1317 in `publish.rs`, 306 in `cache_sync.rs`, 565 in `layer_source.rs`, against 2082 in one file when the task was written.
- Each new test shown red against an inverted implementation, with the failure quoted, then the restore: tar without `--mtime=@0` for the determinism test, and swapping the order of the layer-source branches for the resolution test. The archive guard's red run is `a1bd1ac`.
- `rg -n "cannot publish a flake archive|could not fetch its locked input|source directory is missing|missing flake.nix"` before and after, showing identical text, with `push_layer_rejects_unknown_http_and_non_flake_sources` green.
- Not proved, and said in the MR: no publish or push runs end to end (no credentials, no stub repository in `rig-cli/tests/`), the network fetch inside the locked-input path is not exercised, and the branch is behind `main`, so the pipeline on the rebased tree is the first full run of this diff against main's newer publish flow.

## Open decisions

None. The plan's departures from the spec are the single MR instead of one per migration step, and the sibling layout the spec now records; the reasons are under Approach and under What changed under the task.
