---
title: nix lives in one crate, and one module owns its command line
status: "status::draft"
kind: epic
spec: janitor-nix-invocation
source_mr_iid: 84
split_from_mr_iid: 84
mr_iid: 86
---
# Epic: nix lives in one crate, and one module owns its command line

**Outcome:** rig reaches nix through `rig-nix`, a crate that depends on no rig
crate, and one module inside it builds and spawns every nix command line.
Adding a nix feature flag or a nix call becomes one edit in a crate whose
dependency list fits on a screen, and no call site can spawn nix without the
TLS env.

**Spec:** `.slopkit/specs/janitor-nix-invocation/SPEC.md` (merged, spec MR !84).
Read it before starting. It holds the decisions, the user stories, and what stays
above the crate.

**Delivery shape:** medium · epic+tasks · the move is large, mechanical and
changes no argv bytes, the consolidation is small and changes four, so they land
as two merge requests and the move is reviewable as a move.

## Problem and evidence

Thirteen places spell the feature sentence, in three shapes: seven pass two
`--extra-experimental-features` pairs, four pass `"nix-command flakes"` as one
token (`nix/build.rs:68`, `nix/cache.rs:47`, `nix/cache.rs:66`,
`rig-runtime-core/src/session_fs.rs:444`), and two pass only `nix-command`.
Copies, not a shared spelling. The CLI carries two independent
`flake_update_argv` builders (`cli/commands/add.rs:132`,
`cli/commands/workspace.rs:109`) that spell the same thing to the same binary.

The spawns drifted further. Four of the 11 apply
`rig_core::core::tls::apply_nix_tls` (`nix/build.rs:190`, `nix/cache.rs:223`,
`nix/eval.rs:370`, `registry/pull.rs:740`). The other seven spawn nix with
`NIX_SSL_CERT_FILE` unset: the CLI's `flake update` in
`rig-cli/src/cli/commands/add.rs:99` and `rig-cli/src/cli/commands/workspace.rs:62`,
publish's prefetch (`rig-cli/src/registry/publish.rs:707`), its eval check
(`:697`, inline argv) and its `hash path` (`:809`, inline args), and the
runtime's store copy and `path-info` (`session_fs.rs:441`, `sessions.rs:1185`).

Publish is the one that hides it. `resolve_layer_source` treats a layer with no
local `dir` as needing a fetch of its locked input; `fetch_locked_flake` runs
`nix flake prefetch` through `.ok()?` (`publish.rs:893`), so a fetch that cannot
verify a certificate becomes `None`, the layer is judged to have no source, and
`assert_reconstructable` refuses it with "source directory is missing; cannot
publish a flake archive" (`publish.rs:899`). That refusal fires for any layer
with packages, MCP servers, models, scripts, triggers, or a trigger provider,
which is most real layers. Neither message names certificates.

The code also sits in the wrong crate. `rig-core/src/nix/` is nine files and
2,696 lines, plus the 396-line `core/nix_system.rs`. `rig-core`'s own
`registry/pull.rs`, `session/agent.rs` and `session/secrets.rs` call nix, so the
extraction cannot sit above rig-core. The CLI keeps `rig-cli/src/nix/mod.rs` as
a one-line re-export so `crate::nix::…` resolves, and 46 references across 20
files read `crate::nix::` or `rig_core::nix::`. `rnix` and `rowan` are rig-core
dependencies for one 299-line source inspector (`nix/source.rs`), and both
manifests list them even though the CLI only mentions `rnix` in comments.

## What the epic delivers

At the end of task 1, `runtime-rs/crates/rig-nix` is a workspace member and a
path dependency of the CLI, and it holds what rig knows about invoking nix:
binary resolution, the system triples, the failure-detail rule, prefetch argv
and its JSON, narinfo, the cache copy, the build and materialize invocations,
the eval call with its schema types, the source inspector, and the nix half of
the TLS helper. `rig-core` has no nix module, the CLI has no re-export module,
and every caller names the crate. What rig's own model still needs stays up:
the `RigError` type, path and config resolution, the rustls client config, the
OCI card format, and the card-shaped half of the system table. The crate exposes
the PEM fragments and rig-core builds its rustls roots from them, so the
collection exists once instead of twice or zero times.

At the end of task 2, one module in `rig-nix` owns the command line. It holds
the feature prefix, the argv prefix, and the one spawn that applies the TLS env,
so all 11 sites inherit the env and none of them names a flag. Every argv is a
pure function a test calls without spawning anything, including the five that
inline their argv next to the spawn today. A publish whose remote prefetch fails
reports the fetch and nix's output instead of rebuilding from card metadata.

## Out of scope

- A crate for rig-core's own primitives so `rig-nix` could use the error type,
  paths and config directly. Passing them as arguments is the cheap version.
- Any change to what nix evaluates, or to the materialize merge rules. The crate
  calls `nix build` and reads the output.
- The four release and CI shell scripts that also spell the flag. They are not
  rig invocations and the crate cannot own them.
- A capability probe or version check for the experimental features.
- Moving `core/tls.rs` wholesale. Only the nix half and the PEM collection go
  down; the rustls roots stay up, built from the fragments the crate exposes.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | nix moves into `rig-nix`, argv bytes unchanged | — | callers read `rig_nix::…`; `rig-core` has no nix module and the CLI has no re-export; both manifests lose `rnix`/`rowan` where unused; every argv test asserts the bytes it asserts today |
| 2 | one command line, TLS env on every spawn | 1 | the feature prefix and both `flake_update` builders exist once; all 11 spawns carry the bundle; a failed publish prefetch reports the fetch and nix's words; every argv is a pure function with a test |

Task 1 is acceptable on its own: the tree builds, the tests pass, the argv is
byte-identical, and the diff reads as renames once the file move and the
`RigError` constructor path are accounted for. Task 2 is acceptable on its own
because its diff is small, the bytes changed are four sites, and three of them
have an assertion that shows the change.

Task 2 is blocked by task 1 because the module it creates lives in the crate
task 1 creates. Nothing else orders them, and nothing between them is unfinished
work.

## Risks that shape the split

Rename detection is the review of task 1. A reviewer reads `git diff -M` and
accepts the move on the shape of the renames, so task 1 must not also
consolidate anything. Task 2 is where bytes change, and it carries the three
argv assertions that change with them (`nix/build.rs:275`, `nix/cache.rs:267`,
`nix/cache.rs:291`). A test edited to match a mistake and then read as proof is
the failure mode this order exists to prevent.

The move does touch moved bodies in one way, and saying otherwise would put a
false promise in the diff: the moved modules name `RigError` 66 times and
construct it 36 of those, and the spec has the crate own a plain error type with
one conversion in rig-core. So task 1 is a rename plus a constructor path, and
its plan should say that plainly instead of claiming byte-identical bodies. The crate's error must stand
alone, because `rig-runtime-core`'s two best-effort store inspections swallow
failure with `.ok()?` and must keep doing so; they do not need rig-core to read
it.

The TLS bundle is the one piece with state. `nix_bundle_path` writes a combined
PEM under rig's cache directory and memoizes the path in a `OnceLock`; when the
crate takes the directory as an argument, a per-spawn argument meets a
per-process memo and the second caller silently gets the first bundle. Task 2
owns that decision: either the bundle path is handed in once when the crate is
first used, or the memo is keyed by the directory. The epic does not fix it and
task 1 must not settle it while it is moving files.

The nix half of `tls.rs` reaches rig-core in exactly three places:
`core::env::env_first`, `Paths::from_env().cache_dir()` and
`core::atomic::write`. Task 1's plan should name those three and what replaces
each, because they are the only spots where the move is not a cut and paste.
The existing test `extra_roots_and_bundle_are_consistent` compares rig-core's
rustls roots against the fragments, so it stays above the split; the crate
therefore exposes fragments, not just a bundle path.

The system table is card-shaped, so task 1 owns the one cut that is not a
straight copy. `NIX_SYSTEMS`, `NixSystem`, `parse_nix_system` and
`host_nix_system` are pure and move down. `try_closure_for_system`,
`merge_card_systems`, `seed_systems` and `apply_host_closure` are built on
`ArtifactCard`, `CardSystems` and `ImageKind` and stay in `rig-core`, which
takes the image kind as the plain string the crate accepts.

The one-token site in `session_fs.rs` has no argv test today, so it is the only
byte change in task 2 that nothing currently catches. Its task plan must add
that test before changing the site, and the runtime crate's half of task 2 is
otherwise untouched.

## Dependencies

- `runtime-rs/Cargo.toml` gains a member and `rig-cli/Cargo.toml` gains a path
  dependency. The CLI is not a member of the runtime workspace, so the crate is
  built twice and both lockfiles (`runtime-rs/Cargo.lock`,
  `rig-cli/Cargo.lock`) gain the package. Neither lock covers the other; a task
  is not done until both are committed.
- No CI edit is part of this epic. The `test` job loops over both manifests, so
  a new workspace member is linted and tested by the job as it stands. The
  anchor already lists `runtime-rs/**/*` and `rig-cli/**/*`, so the pipeline
  still builds and republishes the runtime image.
- No manual version bump. The runtime HTTP, API and attach contract do not
  change, and the default-branch `set-version` job bumps `VERSION` for any code
  push.
- The toolchain stays the pinned nightly; `rig-nix` adds no toolchain path, so
  `scripts/check-rust-toolchain.sh` is untouched.
- A developer needs the pinned nightly and a linker to compile either manifest,
  which the root devenv provides on Linux.

## Acceptance criteria

Each criterion names its task in the table above. The task plan carries the
criteria for that task's own intermediate state.

- A developer adding a nix feature flag edits one module, and every nix command
  rig runs picks it up. No other file in the tree spells the flag.
- A developer adding a nix call writes a function that returns argv, and the
  test for it runs without a nix binary on the machine.
- On a host whose nix has no CA file of its own, a rig command that makes nix
  fetch over `git+https://` (`rig publish`, `rig add`, `rig workspace update`)
  either completes the fetch or fails with nix's own message. When the operator
  already set `NIX_SSL_CERT_FILE`, rig leaves that value alone.
- `rig publish` of a layer whose source is a locked `git+https://` input, when
  that fetch fails, reports the fetch and nix's output. It does not report
  "source directory is missing; cannot publish a flake archive" for a layer with
  packages.
- `rig add`, `rig workspace update`, `rig publish`, `rig build`, `rig card` and
  a session create hand nix the same argv as before this epic, except the four
  one-token sites, which now carry two tokens: the runtime store copy, the two
  `nix copy` calls, and the `--print-out-paths` build.
- `path-info` against a local store root and `hash path` on a local path keep
  their shorter argv, and the module doc says why.
- `rig-nix` depends on no rig crate. `rig-core`, `rig-runtime-core` and the CLI
  depend on it. `rig-core` has no nix module and the CLI no re-export module, so
  a `crate::nix::` or `rig_core::nix::` path no longer compiles.
- `rig-core` no longer depends on `rnix` or `rowan`. The CLI's manifest lists a
  dependency only when its own code uses it.
- Every command that calls nix behaves as it did before the epic: the CLI
  integration suite passes with no edits in either merge request.

## Proof

- The grep, run at the end of task 2 and pasted in that merge request:
  `grep -rn "extra-experimental-features" --include=*.rs rig-cli/src
  runtime-rs/crates` returns the command-line module and its own tests, nothing
  else. The four `scripts/` hits are the out-of-scope shell scripts and are
  listed so the reader can see they were considered.
- `cargo tree --manifest-path runtime-rs/Cargo.toml -p rig-nix` shows no rig
  crate under it, and `cargo tree --manifest-path runtime-rs/Cargo.toml -i rnix`
  shows `rig-nix` as the only dependent. Paste both in the task 1 merge request,
  together with the two `Cargo.toml` dependency diffs.
- The argv tests: the run that lists every test name, in each merge request.
  Between task 1 and task 2, `git diff` of `build.rs:275`, `cache.rs:267` and
  `cache.rs:291` shows the three assertions changing from one token to two, and
  nothing else moving. Task 2 also shows the new assertion for the
  `session_fs.rs` store copy, written before the site changed.
- The TLS env: a unit test on the spawn that inspects the built `Command` for
  both `NIX_SSL_CERT_FILE` and `SSL_CERT_FILE`, and one where
  `NIX_SSL_CERT_FILE` is already set and the spawn leaves it alone. This is the
  only proof available on CI, because reproducing a missing CA bundle there
  would mean breaking the runner's trust store.
- The publish failure path: a stub `nix` on `PATH` whose `flake prefetch`
  branch prints a curl certificate error to stderr and exits 1, with a layer
  whose source is a locked `git+https://` input. `rig publish` fails with the
  fetch label and nix's stderr quoted; paste the output. Where a host or
  container with no system CA file and `NIX_SSL_CERT_FILE` unset is reachable,
  run the same publish there and paste that instead, since it proves the real
  path.
- The pipeline's `test` job log from each merge request, showing the `lint:`
  and `test:` lines for both manifests green. That job compiles the new crate
  because it is a workspace member, and it is where the claim that no CI edit
  was needed is settled.
- `git diff --stat rig-cli/tests` empty in both merge requests, plus the suite's
  own pass line.
- `git diff -M --stat` for the task 1 merge request, so the reviewer can see the
  move as renames rather than additions and deletions.

## Open decisions

None blocking the split. One choice is deliberately deferred to task 2 and must
be settled in its plan, not discovered during review: where the CA bundle
directory enters the spawn, and whether the once-per-process bundle write is
keyed by it. The spec settles the crate boundary, the feature spelling, the two
exceptions that keep their bytes, and the refusal to keep a `rig_core::nix`
re-export.
