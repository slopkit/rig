---
title: Session registry capabilities live in peer modules
status: "status::draft"
kind: task
spec: janitor-session-registry-modules
mr_iid: 158
---
# Session registry capabilities live in peer modules

**Outcome:** a change to GC and disk hygiene, turn delivery, create and binding, or lifecycle and recovery opens one module that holds that code and its tests, and the registry type keeps its struct, constructor, configuration accessors, lookup and per-session locks. Every public method keeps its name, signature, callable path and behaviour, so no caller outside the crate changes.
**Spec:** [SPEC.md](../../specs/janitor-session-registry-modules/SPEC.md), Solution, Implementation Decisions and Testing Decisions.

## Problem and evidence

`runtime-rs/crates/rig-runtime-core/src/sessions.rs` is 3,520 lines: 2,134 of code, and 1,385 lines holding 40 tests. One `impl SessionRegistry` block holds 64 methods (46 public), and 16 free helpers follow it. They cover lookup and name resolution, session creation, agent binding and rebinding, turn delivery, suspend and resume, stop, delete, archive and recycle, the reaper, recovery on listen, drain and shutdown, and GC of orphaned session directories, workdirs and store paths.

The file took 30 commits since 2026-10-20, 21 since 2026-11-25. Each new capability added its methods beside the rest, so a change to the reaper opens the same file as a change to create or to GC.

The crate already splits the registry by capability: `session_overlay.rs` adds two inherent `impl SessionRegistry` blocks and `session_secrets.rs` adds one, while `session_turn.rs` and `session_services.rs` own turn enqueueing and service startup. The remaining capabilities have no such boundary.

Tests and code have also drifted apart. `gc.rs` holds 12 tests that call `gc_pass` and `gc_pass_with`, whose implementation and disk helpers (state preservation, contained removal, protected-workdir detection, keep-path normalization, tree copying, store basenames, the nix argv) live in `sessions.rs`. Reading a GC test does not show the code it exercises, and changing a disk helper edits a file whose subject is the registry.

## In scope

- The registry's remaining capabilities move into peer modules using the inherent-impl pattern the crate already uses:
  - GC and disk hygiene joins `gc.rs`, beside the 12 GC tests already there.
  - Turn delivery joins `session_turn.rs`.
  - Create and binding gets `session_create.rs`.
  - Lifecycle and recovery gets `session_lifecycle.rs`.
- `sessions.rs` keeps the registry struct and its fields, construction, configuration accessors (transcript retention, unbound TTL, stopped-archive window, model cache, draining flag), lookup and name resolution, and the two per-session lock maps.
- The 40 tests in `sessions.rs` move beside the methods they exercise, with the same names, bodies and assertions. The shared builders (`registry()`, `running_session`, `session_spec`, `fake_registry`, `unbound`, `store`, `status`, `archived_record`) become one test-support module.
- The 12 tests in `gc.rs` stay where they are with the same names, bodies and assertions; the GC pass and its disk helpers move into the same module.
- Visibility widens only to `pub(crate)` where a moved method or helper has a caller in another module. Every public path reachable today stays reachable: a public free function that moves out of `sessions` is re-exported from `sessions`.
- Moved bodies move verbatim. No statement order, error text, log line, status transition, retention rule, lock order, HTTP status or persisted field changes.

## Out of scope

- Any behaviour change, rename, signature change, new trait, wrapper, capability registry or dependency injection.
- Splitting the ACP transport, the session store, the backend trait or any other crate. The runtime HTTP route split has its own task.
- Deduplicating `spec_from_record`, the record-to-spec rebuild shared by create, recycle renewal and recovery. It moves with its group as it is today.
- Rewriting tests to fit a module, moving the test module to a parallel directory tree, or adding tests beyond what the fixture move needs.
- A `VERSION` bump: no runtime contract, image or persisted field changes.

## Risks and unknowns

- **Helpers serve more than one capability.** Several of the 16 free helpers have callers in more than one group: `spec_from_record` in create, renewal and recovery; `set_live_status`, `clear_pending_turn` and `update_pending_receipt` in turn delivery and lifecycle; `preserve_state`, `remove_contained`, `protected_workdir` and `transcript_cutoff` in recycle, GC and delete. Each helper gets one home; a group that needs it calls it at `pub(crate)`. The check is one definition per helper name in the crate after the split, and the compiler plus clippy `-D warnings` on any private item reached across a module boundary. Fallback: the helper stays with the group that owns the state it reads, and the other group calls it.
- **Private registry methods reached across the new seams.** `lock_for`, `runtime_lock`, `store`, `data_dir`, `fail_create`, `refuse_when_draining`, `ensure_session_runtime`, `stop_deleted`, `delete_unbound`, `recover_one`, `after_start`, `forget` and `take_names` are private in `sessions.rs` today. A moved method that calls one needs it `pub(crate)`; a `pub` widening would leak internals into the crate's public API. The check is an inventory of `pub` items in `sessions` and the new modules before and after, showing no new publicly reachable name apart from the re-exports that keep today's paths. Fallback: leave the call inside a method that stays in `sessions.rs`, or go through an existing `pub(crate)` accessor.
- **Public free functions losing their path.** `read_lifecycle`, `path_info_argv` and `normalize_keep` are `pub` in `sessions` today. Moved into `gc.rs` or `session_lifecycle.rs`, they must be re-exported from `sessions` so `rig_runtime_core::sessions::<name>` still resolves. The check is the sorted set of names reachable through `rig_runtime_core::sessions` before and after, and `rig-runtime` compiling untouched. Callers in this workspace import `SessionRegistry`, `LifecycleDefaults`, `ShutdownBudget` and the `DEFAULT_*` constants; `gc_pass` is an inherent method, called in `rig-runtime/src/main.rs` as `registry.gc_pass(...)`, so it needs no module path.
- **A shared test fixture that breaks under `--all-targets`.** Moving builders behind `#[cfg(test)]` into a shared module can leave one group with an unused builder (a `dead_code` error under `-D warnings`), or lose the `repo_config_lock()` guard around the test that sets `RIG_USER_CONFIG`. The check is `cargo clippy --all-targets -- -D warnings` on the final tree and the test list still showing the 40 registry tests and 12 GC tests. Fallback: keep the fixture in the shared module with the narrowest visibility its users need, and keep the env-mutating test wrapped in the lock guard.
- **A move that quietly edits behaviour.** A dropped `?`, a reordered statement or a changed message compiles and only a test that covers that path notices. The check is `git diff -M` on each extraction commit showing moved bodies unchanged apart from visibility and import lines, plus the full `cargo test` run. Fallback: when a body must gain an import or a visibility keyword to compile, keep the edit to those lines and quote it.
- **Sibling inherent impls cannot touch private fields.** The existing overlay and secret-bag blocks reach the registry through `store()`, `data_dir()` and public methods, not through `db`, `bridge` or `backends`. A moved method that touches a private field will not compile in a sibling module. The check is the compiler; on an error, the method gains a `pub(crate)` accessor or stays in `sessions.rs`. Keeping the fields private is the point.

## Dependencies

None. One crate, one task, no migration and no sibling plan; no other MR works on these modules.

## Approach

Follow the split the crate already uses: inherent `impl SessionRegistry` blocks in peer modules, one per reason to change, with no new type or trait and no signature change. `sessions.rs` stays the owner of the struct, construction, configuration accessors, lookup and the two lock maps; the other methods move by capability as the spec groups them.

Put the tests beside the code they exercise, including the free-helper tests: the disk-helper tests (`read_lifecycle`, `normalize_keep`, `copy_tree`, protected removal, `path_info_argv`, `transcript_cutoff`) move with their helpers, and the registry tests move with the capability they drive. The GC tests stay put, with the GC pass and its disk helpers moving under them.

Use one test-support module for the shared builders. The crate already has `crate::test_support` in `lib.rs`, compiled only for tests and holding `repo_config_lock` and `EnvVarGuard`; `gc.rs` and the new modules draw their fixtures from it, so no second test-support module and no copy per module appears. `gc.rs`'s small local fixtures (`registry()`, `record()`, `fs_for()`) may stay or call the shared builder; only the 12 tests' names and assertions are fixed.

Land one MR in commits that each build, lint clean and pass tests, so a bisect lands on a working tree: the fixture move, then each capability with its tests, then the remaining free helpers beside their owners. The extraction is mechanical; keeping each commit green is what makes the diff reviewable.

Rejected: a new crate for the registry (it builds on the same store, backend trait, session types and secret-bag helpers, so a crate boundary adds a manifest without removing coupling); one file per small helper group (the boundary is the reason to change, and lookup and locks stay with the struct); a `SessionRegistry` trait or capability struct (the crate's pattern is inherent impls, and a trait changes every caller's imports).

## Acceptance criteria

- A reviewer changing GC or disk hygiene opens `gc.rs` and finds the GC pass, its disk helpers and the 12 GC tests there.
- A reviewer changing turn delivery opens `session_turn.rs` and finds the inline and queued turn paths, pending-turn replay, drain-aware enqueueing and the settle step there with their tests.
- A reviewer changing create and binding opens `session_create.rs` and finds session creation, the background create task, unbound creation, binding and rebinding, inner-model selection, post-start bookkeeping, create settling and the record-to-spec conversion there with their tests.
- A reviewer changing lifecycle and recovery opens `session_lifecycle.rs` and finds suspend, resume, stop, retire, delete, archive, recycle, renewal, the reaper pass, lifecycle policy reading, transcript retention cutoff, drain refusal and wait, shutdown and recovery there with their tests.
- `sessions.rs` holds the registry struct, construction, configuration accessors, lookup and name resolution, and the per-session lock maps; a change to a capability above does not edit it.
- Every public method of `SessionRegistry` keeps its name, signature, callable path and behaviour; every path a caller reaches today resolves as before, and `rig-runtime` and `rig-cli` compile without changes.
- Every one of the 40 registry tests and the 12 GC tests runs under its old name with its old assertions; no test is deleted, renamed, skipped or rewritten.
- No status transition, retention rule, lock order, log line, error text, HTTP status or persisted field changes, and no `VERSION` bump lands with this MR.
- Each commit in the MR leaves `runtime-rs` building, lint-clean and test-green on its own.

## Proof

- The CI `test` job's commands for `runtime-rs` (`scripts/ci/rust-checks.sh`): `cargo fmt --manifest-path runtime-rs/Cargo.toml --all -- --check`, `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -- -D warnings`, `cargo test --manifest-path runtime-rs/Cargo.toml`. Quote the `test result:` line for the `rig-runtime-core` lib target before and after; the passed count is identical.
- The lib test list before and after: `cargo test --manifest-path runtime-rs/Cargo.toml --lib -- --list | sed 's/.*:://' | sort`. The 40 registry test names and the 12 GC test names are all present under the same names, so no test was lost or renamed in the shuffle.
- `git diff -M` on each extraction commit: moved function bodies are unchanged; additions are `mod`, `use`, `pub(crate)` and re-export lines. Quote the non-move additions and state that the moved bodies produced no diff.
- Public-path inventory before and after: `rg -n '^pub (fn|const|struct|use)'` over `sessions.rs` and the new modules, plus the set of names reachable as `rig_runtime_core::sessions::<name>`. The before and after sets match; `git diff --stat` shows no change outside `rig-runtime-core/src/`, so `rig-runtime` and `rig-cli` compiled untouched.
- Helper home check: each moved free helper and each moved registry method has exactly one definition in the crate (`rg -n 'fn <name>' runtime-rs/crates/rig-runtime-core/src`); no name is defined in two modules.
- Line counts before and after with test modules excluded (`wc -l` and code lines) for `sessions.rs`, `gc.rs`, `session_turn.rs`, `session_create.rs` and `session_lifecycle.rs`, against 2,134 code lines in `sessions.rs` today. Create, lifecycle or GC still sitting in `sessions.rs` shows in both the count and the reviewer's read.
- The green MR pipeline is the durable record; quote its job id and the `test result:` lines.

## Open decisions

None. The spec fixes the capability groups, module names and test-support arrangement; the plan fixes the boundaries and the proof.
