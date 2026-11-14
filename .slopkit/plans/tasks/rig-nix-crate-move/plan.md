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

**Outcome:** `runtime-rs/crates/rig-nix` is a workspace member that `rig-core`,
`rig-runtime-core` and the CLI name, it holds what rig knows about invoking
nix, it depends on no rig crate, and no `crate::nix::` or `rig_core::nix::` path
compiles any more.
**Spec:** `.slopkit/specs/janitor-nix-invocation/SPEC.md`, which settles the crate boundary, what moves and what stays, and the refusal to keep a compatibility shim.
**Epic:** `.slopkit/plans/epics/rig-nix-crate/plan.md`, task 1 of 2.

## Problem and evidence

`runtime-rs/crates/rig-core/src/nix/` holds nine files and 2,696 lines, plus the
396-line `core/nix_system.rs`, and it sits in the wrong crate: `rig-core`'s own
`registry/pull.rs`, `session/agent.rs` and `session/secrets.rs` call nix, so the
module cannot be lifted above rig-core. `rig-cli/src/nix/mod.rs` is a one-line
re-export of eight modules, declared at `rig-cli/src/main.rs:5`, so the CLI's
imports can read `crate::nix::…`. 46 references across 20 files name
`crate::nix::` or `rig_core::nix::`, which is why changing how rig spawns a
subprocess means reasoning about rig-core's whole dependency tree.

Five of those references sit in `rig-runtime-core`, across `backends/nix.rs`,
`session_fs.rs` and `sessions.rs`, and one of them reads
`rig_core::core::nix_system::host_nix_system`. So the second crate that needs
nix depends on the first crate's private module layout today.

`rnix` and `rowan` are listed in `rig-core/Cargo.toml` for one 299-line source
inspector (`nix/source.rs`), and in `rig-cli/Cargo.toml` where the CLI mentions
them in two comments (`cli/commands/new.rs:6,74`,
`registry/push_source.rs:5`) and nowhere else.

The nix half of `core/tls.rs` reaches rig-core in three places:
`core::env::env_first` at lines 93, 143 and 176, `Paths::from_env().cache_dir()`
at line 112, and `core::atomic::write` at line 115. Those three are the only
places where this move is not a cut and paste.

## In scope

- A new crate `runtime-rs/crates/rig-nix`: workspace member of `runtime-rs`, and
  a path dependency of `rig-core`, `rig-runtime-core` and `rig-cli`. It depends
  on no rig crate.
- Moving down: nix binary resolution, the pure system table, the failure-detail
  rule, prefetch argv and its JSON, narinfo, the cache copy, the build and
  materialize invocation, the eval call with its schema types, the source
  inspector, and the nix half of the TLS helper with the PEM fragments.
- The crate owns a plain `Error` with `message` and `hint`, because the moved
  bodies read `.message` in their own tests and one caller builds a hint.
  `rig-core` holds the single `From<rig_nix::Error> for RigError`.
- The image kind crosses as a string: `flake_output_kind` answers with the
  artifact kind it found as a string, and `eval_local_path` and
  `local_inspect_apply` take one.
- Staying above: `RigError`, path and config resolution, the rustls roots and
  client config built from the fragments the crate exposes, the OCI card format,
  and the card-shaped system functions (`try_closure_for_system`,
  `closure_for_system`, `merge_card_systems`, `seed_systems`,
  `apply_host_closure`).
- Deleting `rig-core/src/nix/`, `rig-cli/src/nix/mod.rs` and both module
  declarations.
- `rnix` and `rowan` leave both manifests.
- Both `runtime-rs/Cargo.lock` and `rig-cli/Cargo.lock` carry the package.
- argv bytes are unchanged by this task.

## Out of scope

- The command-line module, the two-token feature prefix, the env on every spawn,
  and publish's prefetch failure detail. That is task 2. The argv tests that
  assert the one-token spelling keep asserting it here.
- Where the CA bundle directory enters the spawn, and whether its
  once-per-process write is keyed by it. Task 2 settles that.
- Any change to what nix evaluates, or to the materialize merge rules.
- The four release and CI shell scripts that also spell the flag.
- A base crate for rig-core's primitives, or a new `rustls` dependency in
  `rig-nix` so it could parse certificates itself. It reads and joins files.
- Adding `--locked` to the CI test job.

## Risks and unknowns

**Rename detection is the review.** Every moved body must arrive unchanged
except the error constructor. Check `git diff -M --stat` for renames and read
each moved file's diff: imports plus `RigError::` becoming `Error::`. A body that
changed for another reason belongs in task 2.

**The error type is the one change inside moved bodies.** The moved files name
`RigError` 66 times and construct it 34, so letting the crate depend on it points
the dependency the wrong way. The crate's `Error` carries the same two fields
(`message`, `hint`), so the moved test bodies that read `.message` compile
unchanged, and `?` keeps working at every call site through one
`From<rig_nix::Error> for RigError` in rig-core. Check: `cargo tree -p rig-nix`
shows no rig crate, and a `resolve_nix()` failure still prints the same message
and install hint. Fallback if the conversion gets noisy: it already cannot, the
`?` sites need no edit.

**One directory, two resolvers.** `nix_bundle_path` writes
`Paths::from_env().cache_dir()/certs/ca-bundle.pem`, and the crate's three
in-crate spawn sites cannot reach `Paths`. The cheap move is a private,
memoized resolver in the crate reading the same `RIG_CACHE_DIR` / `KIT_CACHE_DIR`
/ `XDG_CACHE_HOME` / `HOME` names, with a test that the overrides win. That is a
deliberate duplicate with a real drift risk, and task 2 deletes it when it
decides where the directory enters the spawn. Rejected: handing the directory in
when the crate is first used, which settles task 2's deferred decision and adds
"forgot to wire it" as a silent way to lose the TLS env at four sites.
Check: `cache::default_cache_dir` cannot be reused, because it answers
`…/rig/nix-cache` and honours `RIG_NIX_CACHE_DIR`, so the bundle would move when
a caller sets either.

**The kind becomes a string.** `flake_output_kind` today answers
`Option<ImageKind>` and its only caller, `rig-cli/src/registry/push_source.rs:72`,
stores it in `PushSource.kind`. `eval_local_path` branches on the enum to pick
which schema to deserialize. A string the crate silently defaults is worse than
the enum, so an unrecognised kind is an error naming the value, and the crate
carries one test for it. Check: `cli_inspect` (which drives `eval_local_path`)
and the `push_source` discovery tests pass with no edit.

**Two lockfiles, and a CI job that would not notice them.** One workspace gains
a member and the other gains a path dependency. The `test` job runs plain
`cargo test` with no `--locked`, so a stale lock is rewritten in the runner and
the job goes green. Check: `cargo metadata --manifest-path … --locked` for both
manifests, and the lock diff read by eye. Fallback when the implementer's
session has no cargo: hand-write the `[[package]]` entry in cargo's own shape and
say in the MR that `--locked` was not run.

**No local compiler.** This session root has no `cargo`, `rustc`, `rustfmt` or
`nix`. Compilation is settled by the CI `test` job; nothing in the merge request
may claim a local build.

## Dependencies

None. Task 2 depends on this one, and its command-line module lives in the crate
this task creates.

`rig-runtime-core` gains a `rig-nix` path dependency in the same change, because
its five references cannot go through rig-core once rig-core has no nix module.
No CI edit: the `test` job loops both manifests and `.rig-code-paths` already
covers `runtime-rs/**` and `rig-cli/**`.

## Approach

Create the crate as a rig-free library: std, serde, serde_json, regex, and the
two parsing crates the source inspector already uses. Keep the existing module
names, so the 46 call sites are import-line edits, and add one module for the
system table and one for the TLS half. The rest of the tree reaches the crate as
`rig_nix::bin`, `rig_nix::build`, `rig_nix::cache`, `rig_nix::eval`,
`rig_nix::narinfo`, `rig_nix::prefetch`, `rig_nix::process`, `rig_nix::source`,
`rig_nix::system`, `rig_nix::tls` and `rig_nix::Error`, with no re-export left
behind in rig-core or the CLI.

The crate never parses certificates. It collects the PEM fragments, joins them
and writes the bundle; rig-core keeps `extra_root_certs`, `root_store`,
`with_extra_roots` and `client_config`, built from `rig_nix::tls::pem_fragments`,
so the collection exists once and the existing consistency test still means
something.

The system table splits on whether a function knows about cards:
`NIX_SYSTEMS`, `NixSystem`, `parse_nix_system`, `host_nix_system` and its
`(os, arch)` helper move down with their four tests; everything that takes an
`ArtifactCard` stays and takes the moved types from the crate.

Rejected: keeping a `rig_core::nix` re-export, which would leave every old
import working and therefore never fixed. Rejected: moving rig-core's primitives
into a base crate, which is a much wider diff for a one-way rename.

## Acceptance criteria

- A developer changing something that concerns only nix finds it in a crate
  whose manifest names no rig crate, and no path in `rig-core`,
  `rig-runtime-core` or the CLI reads `crate::nix::` or `rig_core::nix::`.
- Every nix invocation rig makes hands nix the argv it handed it before this
  task, byte for byte, including the one-token feature spelling this task does
  not touch.
- A nix failure that reaches the user prints the message and the hint it prints
  today, whether it came from binary resolution, eval, build or the cache copy.
- `rig inspect` on a local layer directory, on a local agent directory, and on a
  pulled image prints what it prints today, and `rig push` still classifies a
  flake that declares `agent` or `layer` as that artifact kind.
- On a host where nix has a CA bundle to point at, the same four spawns carry
  `NIX_SSL_CERT_FILE` and `SSL_CERT_FILE` as before, and an operator's own
  `NIX_SSL_CERT_FILE` still wins.
- rig-core's rustls trust still includes every anchor the PEM fragments hold.
- `rig-core` no longer depends on `rnix` or `rowan`, and the CLI lists a crate
  only where its own code uses it.
- Both lockfiles name the package and list it under each crate that depends on
  it, and neither manifest builds from a stale lock.
- Every command whose nix call moved behaves as it did before: `rig build`,
  `rig card`, `rig inspect`, `rig publish`, `rig pull`, `rig add`,
  `rig workspace update`, and a session create on the nix backend.

## Proof

- `git diff -M --stat` on the merge request, so the move reads as renames rather
  than additions, and `git diff -M` for the moved files showing imports and the
  `RigError` constructor as the only edits inside them.
- `cargo tree --manifest-path runtime-rs/Cargo.toml -p rig-nix` with no rig crate
  under it; `cargo tree --manifest-path runtime-rs/Cargo.toml -i rnix` and
  `-i rowan` naming `rig-nix` as the only dependent; the three manifest diffs
  pasted beside them.
- `grep -rn "crate::nix::\|rig_core::nix::" --include=*.rs rig-cli/src
  runtime-rs/crates` returning nothing, and `rig-core/src/nix` gone from the
  tree.
- `cargo metadata --manifest-path runtime-rs/Cargo.toml --locked` and the same
  for `rig-cli/Cargo.toml`, both succeeding, plus the two `Cargo.lock` diffs.
  If no compiler is available in the implementer's session, say so and paste the
  diffs alone.
- `cargo test --manifest-path runtime-rs/Cargo.toml -- --list` and the same for
  `rig-cli`, showing the moved test names unchanged: the argv assertions
  (`materialize_argv_matches_ts`, `build_out_path_argv_matches_ts`,
  `copy_to_cache_argv_matches_ts`, `copy_from_cache_argv_matches_ts`,
  `builds_ts_equivalent_argv`, `local_inspect_apply_matches_ts_template`), the
  failure-detail cases, the narinfo and source cases, the four moved system
  cases, and the two new names this task adds (the unknown kind, and the bundle
  directory's env precedence).
- The CLI integration suite's own pass line with `git diff --stat rig-cli/tests`
  empty, since `cli_inspect`, `cli_publish`, `cli_build`, `cli_card`, `cli_pull`
  and `cli_add` are the outside-in check on both the move and the two calls whose
  signature changed.
- The `test` job log's `lint:` and `test:` lines for both manifests, green.

## Open decisions

None. The bundle-directory memo stays with task 2, and this plan says what task 1
does in the meantime.
