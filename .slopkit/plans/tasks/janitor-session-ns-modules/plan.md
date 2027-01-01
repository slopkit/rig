---
title: Session namespaces live in modules by concern
status: "status::draft"
kind: task
spec: janitor-session-ns-modules
mr_iid: 282
---
# Session namespaces live in modules by concern

**Outcome:** a maintainer changing one session namespace rule, uid allocation, the descriptor ownership walk, holder lifetime, helper entry or namespace entry opens the module that owns that rule and its tests, while the runtime, the sandbox helper and every session process behave as they do today.
**Spec:** [SPEC.md](../../specs/janitor-session-ns-modules/SPEC.md).

## Problem and evidence

`runtime-rs/crates/rig-runtime-core/src/session_ns.rs` is 2,488 lines: 1,965 production lines and a 522-line test module with 14 tests starting at line 1,966. It took 15 commits between 2026-11-20 and 2026-12-29 covering uid allocation, the descriptor-only ownership walk, holder namespaces, the root sandbox helper, environment wiping and network namespace entry. It is the largest module in `rig-runtime-core` after the ACP transport, session registry, publish and SSH server splits, and `docs/architecture/session-isolation.md` names it as a central security boundary.

The file already banners three blocks at lines 636, 965 and 1433, but five unrelated rules still share it: identity and uid allocation; ownership and search traversal; holder lifetime and wrapping; helper entry and environment; and entering a session namespace. A change to uid range validation opens the same file as the chown walk, the holder process lifecycle and the helper. A security review of one rule reads all 1,965 production lines, and the chown race tests sit beside uid allocation tests and `net-exec` argument tests.

## In scope

- The session namespace code splits by concern under its existing module path: identity and uid allocation; ownership and search traversal; holder lifetime and wrapping; helper entry and environment; and namespace entry.
- The module root keeps the shared process state, the shared types `Identity`, `NsRef` and `NetRef`, and the public re-exports, so the concern modules do not depend on each other in a cycle.
- Every name reachable today as `rig_runtime_core::session_ns::<name>` stays reachable at that path, `open_beneath` included, and no new public name appears.
- The 14 tests move beside the concern they exercise with their names, fixtures and assertions unchanged. The descriptor-only chown test helper stays private to the ownership module; a fixture used by more than one concern becomes one crate-private test-support module behind `#[cfg(test)]` only if a concern needs it.
- Visibility widens only to `pub(super)` where a sibling module or a shared test module needs it, and no item becomes `pub` or `pub(crate)` to satisfy the split; `open_beneath` keeps its current `pub(crate)` visibility.

## Out of scope

- Any change to uid allocation, uid range refusal, ownership, chown errors, search permissions, namespace setup, helper mode, environment scrubbing, `net-exec`, `enter`, or error messages.
- Renaming tests, public functions, constants or wire arguments, and adding new namespace features, helper arguments or configuration keys.
- Moving code out of `rig-runtime-core`, changing anything outside the session namespace module and its tests, or changing the helper invocation, `bwrap`, `session_net`, `session_fs` or `beneath`.
- A `VERSION` bump: no runtime contract, image or persisted field changes.

## Risks and unknowns

- **Shared constants and process state get copied across the new seams.** `OWNER_MARKER` is read by both identity mapping and the ownership walk, `HOLD_READY` by holder spawn and the hold loop, and `END_GRACE` by holder stop and the helper's default hold grace. `HELPER`, `DATA_DIR` and `DATA_OWNER` are process-wide. A second definition in one concern drifts when the other changes. The check is one definition per constant and static across the session namespace tree, with shared ones in the module root. Fallback: keep any item both concerns read in the module root.
- **The holder argv and the enter parser land on opposite sides of a module boundary.** The holder module builds `__rig-sandbox enter` arguments through `NsRef::arg` and `NetRef::arg`; the namespace entry module parses them. A changed format on one side breaks holder spawn and `wrap` without a compile error. The check is `ns_refs_round_trip_and_reject_garbage`, `net_exec_argv_round_trips`, `the_holder_binds_only_the_runtime_binary_when_it_is_static` and the integration suite `rig-runtime/tests/session_namespace.rs` on a working bwrap host. Fallback: keep `NsRef` and `NetRef` with their `arg` and `parse` in the module root, and both modules use them.
- **Helper dispatch calls into namespace entry, and helper mode has an ordering contract.** `helper_main` dispatches to `hold`, `net-exec` and `enter`; helper mode must run before any thread or runtime starts, and `scrub_process_env` must run while the process is single-threaded. A moved entry point that initialises something first, or loses the call from `rig-runtime`'s `main`, breaks the contract silently. The check is `rig-runtime/src/main.rs` unchanged, `helper_main` still at `rig_runtime_core::session_ns::helper_main`, and the integration tests `a_service_sees_no_runtime_secret_in_any_environ`, `the_hold_kills_what_outlives_the_runtime` and `the_inherited_descriptors_are_only_the_sessions_own_namespaces`. Fallback: leave `helper_main` in the module root as dispatch over the concern modules.
- **The ownership walk loses a safety property while moving.** The walk must stay descriptor-based through `open_beneath`, never follow a link, and keep its 1,000,000 entry and 60 second budget and marker rule. Splitting identity from ownership can separate the marker constant from one side or move the test-only `chown_tree` helper away from its race tests. The check is `chown_tree_never_follows_a_link_out`, `the_ownership_walk_stops_at_its_budget`, `chown_tree_survives_a_concurrent_link_swap` and `grant_traverse_adds_search_only_inside_the_data_dir`, plus `homes/views.rs` still reaching `open_beneath` at its old path. Fallback: move the walk, its descriptor helpers and its test helper as one unit without rewriting their logic.
- **Visibility widens to make the split compile.** Moved tests and sibling calls reach private helpers. The check is a `rg -n '^pub'` inventory of the root and concern modules before and after: the set of names reachable as `rig_runtime_core::session_ns::<name>` is unchanged, no new `pub` appears, and nothing is `pub(crate)` beyond `open_beneath`. `rig-runtime`, `rig-cli` and the rest of `rig-runtime-core` compile untouched. Fallback: put a shared internal in the module root, or make it `pub(super)` so both peer modules see it.
- **A test or fixture is lost in the shuffle.** `session()` and `other_group()` serve only the tests they sit beside today, and a misplaced fixture or leftover import fails under `-D warnings`. The check is the lib test list before and after compared by test function name, showing all 14 names, and `cargo clippy --all-targets -- -D warnings` on the final tree. Fallback: keep each fixture in the concern whose tests use it; a fixture two concerns use gets one `#[cfg(test)]` test-support module.
- **A move quietly edits behaviour.** A dropped `?`, a reordered statement or a reworded error still compiles. The check is `git diff -M` on each extraction commit showing moved bodies unchanged apart from visibility and import lines, plus the full suite. Fallback: when a body needs an import or visibility keyword, keep the edit to those lines and quote it.
- **The host's bubblewrap is broken independently of the move.** The spec records four `rig-runtime-core` failures with `bwrap: Can't bind mount /oldroot/etc/hosts` on clean `main` and a baseline of 496 passing tests. The developer compares the same selection on clean `main` and the branch; a test that passed before must pass after, and one that skips without a working bubblewrap keeps skipping. The CI `test` job on a working runner is the behavior proof.

## Dependencies

None. One crate, one task, no migration and no sibling plan; the ACP transport, session registry, publish and SSH server splits this follows are merged.

## Approach

Split by reason to change, not by line count or by function. Identity and uid allocation owns the uid range and its checks, the persisted uid map, shared-workdir keying, mapped owners and the host-workdir refusal. Ownership and traversal owns the descriptor-only chown walk, its budget, `own_session_files`, `own_new_dir`, search permission and the race tests. Holder lifetime and wrapping owns `NsRef` and `NetRef` use, holder argv, spawning, liveness, the namespace map, stop and `wrap`/`wrap_net`. Helper entry and environment owns `__rig-sandbox` dispatch, enabling the helper, environment scrubbing, the hold loop, namespace reaping and parent checks. Namespace entry owns `net-exec` parsing and execution, `enter`, namespace descriptor opening, IPC joining and dropping to the session user.

The module root holds what more than one concern reads: the shared types with their argument parsing, the process-wide helper and data-dir state, and re-exports for every public name. Concerns import from the root rather than from each other where possible, so the dependency graph stays a star instead of a cycle.

Move in the spec's order: namespace entry with its tests first, then ownership and traversal with its tests, then holder lifetime and wrapping, then helper entry and environment, leaving identity allocation and the module root last. Each stage compiles, lints clean and passes the test set before the next starts, so a bisect lands on a working tree. Tests move with the concern they exercise; fixtures stay in that concern unless two need the same one.

Rejected: a new crate, since every caller is in the same workspace and the module carries no separate dependency set; moving holder behavior into `bwrap`, which owns mount arguments while this module owns process identity, uid allocation and holder lifetime; and leaving the tests in the root module, which forces wider visibility on every moved internal.

## Acceptance criteria

- Given a maintainer changing the uid range, allocation or shared-workdir ownership, the change touches one module holding those rules and their five identity tests, with no descriptor chown, holder or namespace entry code in it.
- Given a maintainer changing the descriptor chown walk, its budget or search permission, the change touches one module holding the walk, the descriptor helpers, `open_beneath` and the four ownership tests.
- Given a maintainer changing holder creation, liveness, stop or `wrap`, the change touches one module holding those and the holder argv test, with no helper dispatch or `net-exec` code.
- Given a maintainer changing `__rig-sandbox` dispatch, environment scrubbing, the hold loop or namespace reaping, the change touches the helper module; given a change to `net-exec` or `enter`, the change touches the namespace entry module and its `net-exec` tests; given a change to the namespace reference format, its round-trip test sits with the shared type or the entry that parses it.
- Given the finished split, every name reachable as `rig_runtime_core::session_ns::<name>` before the split still resolves there, `open_beneath` included, and no new public name appears.
- Given a root runtime allocating a session uid, allocation stays serialized by the uid-map lock and survives a restart; given a session start, the ownership walk stays descriptor-based, never follows a link, keeps its 1,000,000 entry and 60 second budget and keeps its marker rule; given a session process, the helper still runs before any thread starts, clears the process environment, validates the namespace user owner and drops to the session user; all error wording is unchanged.
- Given the test suite, all 14 pre-move test names run with unchanged assertions, and the session namespace integration tests behave as on clean `main`, including the recorded bubblewrap host failures.
- Given the finished diff, no item gained visibility wider than the split needs, no file outside the session namespace module and its tests changed, and no `VERSION` bump lands with this MR.

## Proof

- The lib test list before and after: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core --lib -- --list | sed 's/.*:://' | sort`. The 14 session namespace test names are all present under the same names, so no test was lost or renamed.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core --lib` before and after: quote the `test result:` lines against the 496-passing clean-`main` baseline, and run the same selection on clean `main` for any bubblewrap failure.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime --test session_namespace` passes on a working runner, or matches clean `main` where this host's bwrap fails; the CI `test` job is the durable record on a working runner.
- The CI `test` job commands (`scripts/ci/rust-checks.sh`): `cargo fmt --manifest-path runtime-rs/Cargo.toml --all -- --check`, `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -- -D warnings`, and `cargo test --manifest-path runtime-rs/Cargo.toml` are green, so no widened visibility or unused fixture is waived.
- `git diff -M` on each extraction commit: moved function and test bodies produce no diff; additions are `mod`, `use`, `pub(super)` and re-export lines. Quote any exception.
- Public-path inventory: `rg -n '^pub' runtime-rs/crates/rig-runtime-core/src/session_ns*` before and after, plus the sorted set of names reachable through `rig_runtime_core::session_ns`. The sets match, `open_beneath` is the only `pub(crate)` item, and `git diff --stat` shows no change outside `rig-runtime-core/src/` for those files.
- Shared-name check: `rg -n 'OWNER_MARKER|HOLD_READY|END_GRACE|fn arg|fn parse' runtime-rs/crates/rig-runtime-core/src/session_ns*` shows one definition each, in the module root where two concerns read them.
- Line counts with test modules excluded (`wc -l`) for the module root and each concern against the 1,965 production lines today; identity, ownership, holder, helper or entry code still sitting in the root shows in both the count and the reviewer's read.

## Open decisions

None. The spec settled the five concerns, the shared root, the visibility rule and unchanged session namespace behavior.
