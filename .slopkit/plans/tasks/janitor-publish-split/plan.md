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

**Outcome:** a change to how a layer's source tree is found, fetched, synthesized, archived or hashed lands in one module of about 540 lines that names nothing about cards, closure sizes or the publish flow; a change to how a closure's size or the binary-cache upload is computed lands in a second, smaller module; and `publish/mod.rs` keeps the publish flow, card shaping, repo removal and the CLI surface at the addresses it has today, so no file outside `registry/publish/` moves.
**Spec:** `.slopkit/specs/janitor-publish-split/SPEC.md` — Target structure, Migration order, Acceptance criteria.

## Problem and evidence

`rig-cli/src/registry/publish.rs` is 2814 lines; the test module starts at 2083, so 2082 code lines in one file. Its own `// ---` banners already mark four unrelated reasons to change, and the two largest blocks have no direct tests.

The layer-source block (banners at 608 and 1150) holds `archive_layer_flake`, `validate_layer_flake`, `check_layer_imports`, `existing_layer_source`, `prefetch_locked_layer_input`, `assert_reconstructable`, `materialize_layer_source` and `resolve_layer_source`: 540 lines of filesystem, `tar` and nix. The tests touch it only through `push_layer`'s four rejection messages, `assert_reconstructable`'s trigger case, two argv builders, and the two import-escape cases. Nothing asserts what `resolve_layer_source` chooses, what `archive_layer_flake` produces, or what the cache upload overwrites; those are the three behaviours a change there would break silently.

The closure-size and cache-sync block (banners at 391 and 515, through 607) holds the narinfo walk, the incremental size assignment, the pull units and `sync_binary_cache_to_s3`. One test covers `assign_incremental`, one covers `cache_file_overwrites`; the upload itself is covered by neither.

Everything else is 1300 lines of publish flow, card objects, and `repo remove`, sharing the file with the two blocks above, so a change to tag authority and a change to nix prefetch open the same 2800-line diff. The file took 30 commits in ninety days. `avatar_file` lived here as well as in `card_build.rs` until !101 — the shape a file with no internal boundary produces.

Exactly three files import from this module: `cli/commands/publish.rs` (the publish surface), `cli/commands/repo.rs` (the repo-remove surface), `cli/commands/card.rs` (`avatar_file`, which does not move). So a split that keeps the addresses changes nothing outside `registry/publish/`, and a caller edit anywhere else means the split broke its own promise.

The spec's line map was measured on a 2787-line file. Every number after line 363 is 27 higher in the current tree, because the card section grew after the survey; the boundaries are where the banners are, the offsets are not to be trusted.

## In scope

- `publish.rs` becomes `registry/publish/mod.rs`, with the layer-source block and the closure/cache block each in a private child module of that directory.
- Every name reachable today as `crate::registry::publish::<name>` stays reachable at exactly that path. There are 44 today and 16 of them move; no moved name gains a second address.
- The child modules own the tests for their own code. Every pre-existing test keeps its name and its assertions; only its module path and `use` lines change.
- Tests that characterize the three behaviours the split would otherwise be unable to defend, written before anything is extracted: the three outcomes of layer-source resolution, the archive's determinism, and the cache upload's overwrite rule.
- The existing error strings, card fields, tag rules and CLI flags, unchanged down to the wording.

## Out of scope

- Any change in what publishing does. No new flag, card field, dependency, crate or file format.
- Rewriting `publish_image_with_client`'s 275 lines, or any other body the move displaces.
- Moving card shaping (185 lines) or `repo remove` (~170 lines) out of `publish/mod.rs`. Each has one caller today; moving them is taste, not structure.
- Testing the network half of the locked-input fetch, or building a stub repository to drive a publish end to end.
- Anything in `runtime-rs` or `rig_core`.

## Risks and unknowns

- **The file moves under this task.** !101 tidies the same file and the file grew 27 lines between the spec and this plan. On its own that would cost one rebase, but the single-MR shape costs more than the spec's step-per-MR order did: in-flight publish work rebases once against the whole MR rather than once against an empty move. The check is `git log --oneline` on the file for commits this branch does not carry, at start and before each push; the fallback is to re-derive the boundaries from the banners after a rebase instead of resolving hunks by line number.
- **A glob re-export drops a name, and the compiler does not always notice.** `sync_binary_cache_to_s3`, `walk_local_closure`, `assign_incremental` and `local_closure_file_size` have no caller outside this file, so losing one breaks nothing that compiles. The check is the 44-name inventory diffed before and after; the fallback is to name the re-exports explicitly rather than glob.
- **A child module reaches back into the parent.** Two crossings are legitimate and known: `copy_dir_all` is called by `push_layer`, which stays, and `log` is called by the cache sync. A third one means the boundary is wrong. The check is the `use super::` lines of both child modules; the fallback is to stop the step and report the crossing, not to grow a shared `util` module.
- **The move leaves an import behind, and `-D warnings` turns it red.** `std::process::Command` is used only by the tar invocation in `archive_layer_flake`; `OnceLock`, `Regex` and `block_on` are each used on both sides and stay in the parent. The check is clippy, which fails on the unused import; this is a warning that the split is incomplete, not a reason to allow it.
- **A characterization test that passes for the wrong reason.** One archive of one tree proves nothing about determinism, and a test that only asserts a `sha256-` prefix passes whether or not the tar flags survive. Each new test must be shown red against a deliberately inverted implementation before it counts.
- **A test that needs nix, and a suite that must still run without it.** `archive_layer_flake` and `prefetch_locked_layer_input` resolve `nix`; the archive path also runs system `tar`. The CI `test` job runs on a nix-tagged runner inside `nix shell`, so both are present there; a developer checkout may have neither. The check is a `cargo test` run on the developer's machine and the test names in the CI log; the fallback is a printed skip when nix cannot be resolved, which still lets the CI run be the guard.
- **Determinism can regress without any test noticing.** A republished layer whose bytes move would churn the cache, and nothing downstream fails. The determinism test is the only guard, so its red demonstration is part of the work, not a formality.
- **A step rewords an error.** `"cannot publish a flake archive"`, `"could not fetch its locked input"`, `"source directory is missing"` and `"missing flake.nix"` are asserted or documented. The check is the same `rg` before and after, and `git show -M` on the lines; a step that has to touch one is out of scope and stops there.
- **The spec overstates the integration coverage.** `rig-cli/tests/cli_publish.rs` and `cli_remove.rs` assert argument errors and a missing-credentials message; neither constructs a repository, so nothing drives `publish` or `push_layer` end to end in CI. The split's equivalence rests on the unit suite, the name inventory and the untouched strings, and the MR must say so rather than imply a publish ran.

## Dependencies

!101 tidies the same file. It changes nothing this split depends on, so it is an ordering preference rather than a blocker: land after it if it is still open, otherwise expect one rebase. Nothing else in flight constrains this: no schema, no runtime, no other file.

## Approach

Keep the addresses. The two extracted modules are private children of `publish/`, and the parent re-exports what moves, so the three caller files compile untouched. A `pub mod` would publish a second, deeper address for every moved function and split the very surface the split exists to preserve. Keeping callers still is also what makes "this was structural" checkable: an edit to a caller is a lost name, not a cleanup.

Split by reason to change, following the banners that are already there. Closure sizes and the cache upload are one concern (what the repo will hold, how big it is, what gets uploaded); the layer-source block is another (how a tree is found, fetched, synthesized, archived and hashed). Card shaping and `repo remove` stay in the parent: each has one caller and the seam between them and the flow is a call, not a shared state.

Characterization first, in its own commit. Tests written after a move describe the moved code, so they cannot tell a reader whether the move changed anything; tests written before it can. They also settle the archive's determinism question while the implementation is still where the banners put it.

One MR, ordered commits, each compiling and green: the file becomes a directory and nothing else; the tests; the layer-source extraction; the cache extraction; the tests beside their code. The spec's Migration order made each step its own `kit::refactor` MR; this plan keeps the order and drops the MR boundary, because the steps are cut-and-paste moves with no behaviour to review separately and four extra loops buy nothing. The cost, named in Risks, is that concurrent work rebases once against the whole change instead of once against an empty move.

Tests follow the code, with one exception that the split has to answer: `ImportTemp` is used by the `push_layer` test, which stays, and by the three import-check tests, which move. It gets one definition reachable from both, not a copy per module — a second copy is exactly the failure this task exists to prevent.

Rejected: retyping the moved code (hides the move and is how an error string changes by accident); a `publish/util.rs` for shared helpers (the spec's cycle warning, and both crossings are one function each); moving the test module into a parallel directory tree before the code moves (the tests would change path twice).

## Acceptance criteria

- A reviewer changing how a layer's source tree is resolved, prefetched, synthesized, archived or hashed reads one module of about 540 lines and finds no card field, no closure size, no S3 upload, no tag rule and no `publish_image` in it.
- A reviewer changing how a closure's size or the cache upload is computed reads a second module of about 220 lines, and nothing about layer sources appears in it.
- `publish/mod.rs` holds the publish flow, card shaping, repo removal and the CLI surface, and no file outside `registry/publish/` changes in this MR.
- Every name reachable as `crate::registry::publish::<name>` before the split is reachable at that same path afterwards, and no moved name gains a second address.
- Every test that exists before the split still runs under the same test name with the same assertions.
- A change to which of the three layer-source outcomes wins, to the archive's determinism, or to the cache upload's overwrite rule fails a test that names the behaviour it broke, on its own, without failing an unrelated publish-flow test.
- No CLI output, error message, card field, tag rule or exit code differs; `rig publish`, `rig publish --all` and `rig repo remove` read as they do today.
- Every commit in the MR leaves `rig-cli` building, lint-clean and test-green, so a bisect lands on a working tree.

## Proof

- `cargo fmt --manifest-path rig-cli/Cargo.toml --all -- --check`, `cargo clippy --manifest-path rig-cli/Cargo.toml --all-targets -- -D warnings`, `cargo test --manifest-path rig-cli/Cargo.toml`. Quote the `test result:` line for the lib target and for each integration binary that runs. CI's `test` job runs the same three, so the green pipeline is the durable record.
- The name inventory, taken once on the parent commit and once on the final tree, with `grep -oE '^pub(\(crate\))? (fn|struct|enum|const|use|type) [A-Za-z_0-9]+'` over the file and then over the module plus the re-export lines, each `sort`ed. 44 lines today, the diff empty; quote both counts and the empty diff.
- `cargo test --manifest-path rig-cli/Cargo.toml --lib -- --list | sed 's/.*:://' | sort` before and after: the only added names are the new characterization tests, so a test cannot be lost in the shuffle and a dropped one cannot hide behind an added one.
- `git show --stat -M` on each move commit: the rename with its similarity score, additions limited to `mod` and `use` lines, and the moved lines unchanged. `rg -n 'use super::' rig-cli/src/registry/publish/` returns only the `log` and `copy_dir_all` crossings named in Risks.
- `wc -l` for the three files, plus code lines with the test module excluded, against the 2082 in one file today.
- Each new test shown red against an inverted implementation, with the failure quoted, then the restore: tar without `--mtime=@0` for the determinism test, an overwrite rule that never overwrites for the cache test, and swapping the order of the layer-source branches for the resolution test.
- `rg -n "cannot publish a flake archive|could not fetch its locked input|source directory is missing|missing flake.nix"` before and after, showing identical text, with `push_layer_rejects_unknown_http_and_non_flake_sources` green.
- Not proved, and said in the MR: no publish or push runs end to end (no credentials, no stub repository in `rig-cli/tests/`), and the network fetch inside the locked-input path is not exercised.

## Open decisions

None. The plan's one departure from the spec is the single MR instead of one per migration step; the reason is under Approach and the cost is under Risks. Card shaping and the test module's placement are settled by the spec and by the move itself.
