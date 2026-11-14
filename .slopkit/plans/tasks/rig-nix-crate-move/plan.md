---
title: nix lives in rig-nix, and every caller names the crate
status: "status::draft"
kind: task
parent: rig-nix-crate
spec: janitor-nix-invocation
source_mr_iid: 86
split_from_mr_iid: 86
mr_iid: 87
---
# Task: nix lives in rig-nix, and every caller names the crate

**Outcome:** `runtime-rs/crates/rig-nix` is a workspace member and a path dependency of the CLI, it holds what rig knows about invoking nix, it depends on no rig crate, and no `crate::nix::` or `rig_core::nix::` path compiles any more.
**Spec:** `.slopkit/specs/janitor-nix-invocation/SPEC.md` — the crate boundary, what moves and what stays, no compatibility shim, testing decisions.
**Epic:** `.slopkit/plans/epics/rig-nix-crate/plan.md`, task 1 of 2.

## Problem and evidence

`runtime-rs/crates/rig-core/src/nix/` is nine files and 2,696 lines, plus the 396-line `core/nix_system.rs`, and it sits in the wrong crate: `rig-core`'s own `registry/pull.rs`, `session/agent.rs` and `session/secrets.rs` call nix, so the module cannot be lifted above rig-core. The CLI keeps a one-line re-export at `rig-cli/src/nix/mod.rs` so `crate::nix::…` resolves. 46 references across 20 files read `crate::nix::` or `rig_core::nix::`, which is why changing how rig spawns a subprocess means reasoning about rig-core's whole dependency tree.

`rnix` and `rowan` are rig-core dependencies for one 299-line source inspector, and both manifests list them even though the CLI only mentions `rnix` in comments.

The nix half of `core/tls.rs` reaches rig-core in exactly three places — `core::env::env_first`, `Paths::from_env().cache_dir()` and `core::atomic::write` — so it cannot move until each has a replacement.

## In scope

- A new crate `runtime-rs/crates/rig-nix`: workspace member of `runtime-rs`, path dependency of `rig-cli`, and it depends on no rig crate.
- Moving down: nix binary resolution, the pure system table, the failure-detail rule, prefetch argv and its JSON, narinfo, the cache copy, the build and materialize invocation, the eval call with its schema types, the source inspector, and the nix half of the TLS helper together with the PEM fragments.
- Staying above: `RigError`, path and config resolution, the rustls client config built from the fragments the crate exposes, the OCI card format, and the card-shaped system functions (`try_closure_for_system`, `merge_card_systems`, `seed_systems`, `apply_host_closure`).
- Deleting `rig-core/src/nix/` and `rig-cli/src/nix/mod.rs`; every caller names the crate.
- A plain error type in the crate, with the single conversion to `RigError` in rig-core; the image kind crosses the boundary as the plain string the crate accepts.
- `rnix` and `rowan` leave rig-core's manifest, and the CLI lists a dependency only where its own code uses it.
- Both `runtime-rs/Cargo.lock` and `rig-cli/Cargo.lock` carry the package.
- argv bytes are unchanged by this task.

## Out of scope

- The command-line module, the two-token feature prefix, the env on every spawn, and publish's prefetch failure detail. That is task 2.
- Where the CA bundle directory enters the spawn, and whether its once-per-process write is keyed by it. Task 2 settles that.
- Any change to what nix evaluates, or to the materialize merge rules.
- The four release and CI shell scripts that also spell the flag.
- A base crate for rig-core's primitives so the new crate could use the error type and paths directly.

## Risks and unknowns

- **Rename detection is the review.** The move must not edit moved bodies beyond the error constructor path. Check: `git diff -M --stat` reads as renames, and each moved file's diff is import lines plus `RigError` construction. If a body changed for another reason, that change belongs in task 2 instead.
- **The error type is the one real change inside the moved bodies.** The moved files name `RigError` 66 times and construct it 33 of those. Letting the crate depend on `RigError` points the dependency the wrong way; wrapping means every call site gains a conversion. Check: `cargo tree -p rig-nix` shows no rig crate. Fallback if the conversion gets noisy: one `From<rig_nix::Error> for RigError` in rig-core and call sites keep `?`.
- **The TLS split can leave rig-core's roots holding nothing.** `extra_roots_and_bundle_are_consistent` compares rig-core's rustls roots against the fragments. Check: that test stays above the split and still passes, which only means something if the fragments are collected once, in the crate.
- **Two lockfiles drift apart.** One workspace gains a member while the other gains a path dependency. Check: both `Cargo.lock` files show the `rig-nix` package in the same merge request, and `runtime-rs` alone is not enough.
- **No local compiler.** This session root has no `cargo`, `rustc`, `rustfmt` or `nix`. Compilation is settled by the CI `test` job; nothing in the merge request may claim a local build.

## Dependencies

None. Task 2 depends on this one. No CI edit needed: the `test` job loops over both manifests, and `.rig-code-paths` already covers `runtime-rs/**` and `rig-cli/**`.

## Approach

Create the crate as a rig-free library: std, serde, regex, and the two parsing crates the source inspector already uses. Move the module tree as a move, then fix imports. Take the three rig-core reach-ins as arguments rather than dragging rig-core down: the cache directory for the bundle, and small local equivalents for the env lookup and the atomic write. Keep the rustls roots above and expose the PEM fragments from the crate, so the collection exists once. Pass the image kind as the plain string the crate accepts and convert once, at the rig-core call site.

Rejected: keeping a `rig_core::nix` re-export, which would leave every old import working and therefore never fixed. Rejected: moving rig-core's primitives into a base crate, which is a much wider diff for a one-way dependency rename.

## Acceptance criteria

- A developer changing something that concerns only nix finds it in a crate whose manifest names no rig crate.
- `rig-core` has no nix module and the CLI has no re-export module, so a `crate::nix::` or `rig_core::nix::` path no longer compiles.
- Every nix invocation rig makes hands nix the argv it handed it before this task.
- `rig-core` does not depend on `rnix` or `rowan`, and the CLI lists a dependency only where its own code uses it.
- rig-core's rustls trust still includes every anchor the PEM collection finds, and the collection exists once.
- `rig build`, `rig card`, `rig publish`, `rig add`, `rig workspace update` and a session create behave as they did before the task.
- Both lockfiles carry the new package.

## Proof

- `cargo tree --manifest-path runtime-rs/Cargo.toml -p rig-nix` showing no rig crate under it, and `cargo tree --manifest-path runtime-rs/Cargo.toml -i rnix` showing `rig-nix` as the only dependent; both pasted with the two manifests' dependency diffs.
- `grep -rn "crate::nix::\|rig_core::nix::" --include=*.rs rig-cli/src runtime-rs/crates` empty, and no `rig-core/src/nix` directory left.
- The nix argv unit tests, listed by name, with bodies unchanged apart from import paths.
- `git diff -M --stat` on the merge request, so the move reads as renames rather than additions.
- `git diff --stat rig-cli/tests` empty, plus the CLI integration suite's own pass line.
- The `test` job log's `lint:` and `test:` lines for both manifests, green.

## Open decisions

None. The bundle-directory memo is deliberately left to task 2.
