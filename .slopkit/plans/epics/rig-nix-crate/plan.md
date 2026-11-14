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

**Outcome:** rig invokes nix through a `rig-nix` crate that does not depend on
rig-core, and every nix argv is built and spawned by one command-line module
inside it. Adding a feature flag or a nix call becomes one edit in a crate whose
dependency list fits on a screen, and no call site can forget the TLS env.

**Spec:** `.slopkit/specs/janitor-nix-invocation/SPEC.md` (merged, spec MR !84).
Read it before starting. It holds the decisions, the user stories, and what stays
above the crate.

**Delivery shape:** medium · epic+tasks · the move is large, mechanical and
changes no argv bytes, the consolidation is small and changes some, so they land
as two merge requests and the move is reviewable as a move.

## Problem and evidence

Thirteen places spell the feature sentence, in three shapes: seven pass two
`--extra-experimental-features` pairs, four pass `"nix-command flakes"` as one
token (`nix/build.rs:68`, `nix/cache.rs:47`, `nix/cache.rs:66`,
`rig-runtime-core/src/session_fs.rs:444`), and two pass only `nix-command`.
Copies, not a shared spelling.

The spawns drifted further. Four of the 11 apply
`rig_core::core::tls::apply_nix_tls`: `nix/build.rs:190`, `nix/cache.rs:223`,
`nix/eval.rs:370`, `registry/pull.rs:740`. The other seven spawn nix with
`NIX_SSL_CERT_FILE` unset: the CLI's `flake update` in
`rig-cli/src/cli/commands/add.rs:99` and `rig-cli/src/cli/commands/workspace.rs:62`,
publish's prefetch (`rig-cli/src/registry/publish.rs:707`), its eval check
(`:697`, inline argv) and its `hash path` (`:809`, inline args), and the
runtime's store copy and `path-info` (`session_fs.rs:441`, `sessions.rs:1185`).
Publish is the one that hides it: the prefetch runs through `.ok()?` and a
`path:` fallback, so a fetch that cannot verify a certificate turns into a layer
rebuilt from card metadata, and for a layer with packages, MCP servers or
scripts that ends as "not reconstructable". Neither message names certificates.

The code also sits in the wrong crate. `rig-core/src/nix/` is nine modules and
2,696 lines, plus the 396-line `core/nix_system.rs`. `rig-core`'s own
`registry/pull.rs`, `session/agent.rs` and `session/secrets.rs` call nix, so the
extraction cannot sit above rig-core. The CLI keeps
`rig-cli/src/nix/mod.rs` as a one-line re-export so `crate::nix::…` resolves,
and 46 references read `crate::nix::` or `rig_core::nix::` across the tree.
`rnix` and `rowan` are rig-core dependencies for one 299-line source inspector.

## What the epic delivers

At the end of task 1, `runtime-rs/crates/rig-nix` is a workspace member and a
path dependency of the CLI, and it holds what rig knows about invoking nix:
binary resolution, the system triples, the failure-detail rule, prefetch argv
and its JSON, narinfo, the cache copy, the build and materialize invocations,
the eval call with its schema types, the source inspector, and the nix half of
the TLS helper. `rig-core` has no nix module, the CLI has no re-export module,
and every caller names the crate. What rig's own model still needs stays up:
the `RigError` type, path and config resolution, the rustls client config, and
the OCI card format.

At the end of task 2, one module in `rig-nix` owns the command line. It holds the
feature prefix, the argv prefix, and the one spawn that applies the TLS env, so
all 11 sites inherit the env and none of them names a flag. Every argv is a pure
function a test calls without spawning anything, including the five that inline
their argv next to the spawn today. A publish whose remote prefetch fails
reports what nix said instead of rebuilding from card metadata.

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
| 1 | nix moves into `rig-nix`, argv bytes unchanged | — | callers read `rig_nix::…`; `rig-core` has no nix module and the CLI has no re-export; every argv test asserts the bytes it asserts today |
| 2 | one command line, TLS env on every spawn | 1 | the feature prefix exists once; all 11 spawns carry the bundle; a failed publish prefetch reports nix's detail; every argv is a pure function with a test |

Task 2 is blocked by task 1 because the module it creates lives in the crate
task 1 creates. Nothing else orders them, and nothing between them is unfinished
work: task 1 leaves a tree that builds, tests and publishes exactly as today.

## Risks that shape the split

Rename detection is the review of task 1. A reviewer reads `git diff -M` and
accepts the move on the shape of the renames, so task 1 must not also consolidate
anything. Task 2 is where bytes change, and it carries the three argv assertions
that change with them (`nix/build.rs:277`, `nix/cache.rs:267`,
`nix/cache.rs:291`). A test edited to match a mistake and then read as proof is
the failure mode this order exists to prevent.

The move does touch moved bodies in one way, and saying otherwise would put a
false promise in the diff: the nine modules construct `RigError` 66 times, and
spec has the crate own its error type with one conversion in rig-core. So task 1
is a rename plus a constructor path, and its plan should say that plainly
instead of claiming byte-identical bodies.

The system table is card-shaped, so task 1 owns the one cut that is not a
straight copy. `NIX_SYSTEMS`, `NixSystem`, `parse_nix_system` and
`host_nix_system` are pure and move down. `try_closure_for_system`,
`merge_card_systems`, `seed_systems` and `apply_host_closure` are built on
`ArtifactCard`, `CardSystems` and `ImageKind` and stay in `rig-core`, which takes
the image kind as the plain string the crate accepts.

The TLS env needs a bundle path, and spec says the crate takes the cache
directory as an argument rather than reading rig's config. Where that path
enters the spawn is task 2's decision, made once in the module doc: an argument
per spawn, or one value handed in when the crate is first used. The epic does not
fix it, and it should not be settled in task 1.

## Acceptance criteria

- A developer searching the Rust tree for `--extra-experimental-features` finds
the command-line module and nothing else.
- Every nix invocation rig spawns carries `NIX_SSL_CERT_FILE` and `SSL_CERT_FILE`
pointing at rig's combined bundle, and a value the operator already set wins.
- `rig publish` of a layer whose flake input is `git+https://`, on a host whose
nix has no CA bundle of its own, either completes the prefetch or fails naming
the fetch and nix's output. It does not rebuild the layer from card metadata and
does not report "not reconstructable" for a layer with packages.
- `rig publish`, `rig workspace update`, `rig add`, `rig build`, `rig card` and a
session create leave the same argv bytes as today, except the three one-token
sites, which now carry two tokens.
- `rig-nix` depends on no rig crate, and `rig-core`, `rig-runtime-core` and the
CLI depend on `rig-nix`.
- `rig-core` no longer lists `rnix` or `rowan`, and the CLI lists them only if it
uses them directly.
- The CLI integration tests pass without edits across both merge requests.
- `cargo clippy --all-targets -- -D warnings`, `cargo fmt --all -- --check` and
`cargo test` pass for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml` after each
of the two merge requests.

## Proof

- The grep in the first criterion: the command and its output, run at the end of
task 2.
- A unit test on the spawn that inspects the built `Command` for both env vars,
plus one where `NIX_SSL_CERT_FILE` is already set and the spawn leaves it alone.
This is the only proof available on a CI machine, because reproducing a missing
CA bundle there would mean breaking the runner's trust store.
- For the publish case, a run against a host or container with no system CA file
and `NIX_SSL_CERT_FILE` unset, pasting the error. Where that is not reachable, a
stub `nix` on `PATH` that exits non-zero with a curl certificate error, which
proves the message carries nix's own words instead of the reconstruct fallback.
- The argv tests: their assertions at the end of each task, and `git diff` of the
three one-token assertions between the two tasks.
- `cargo tree` for `rig-nix`, `rig-core` and `rig`, pasted in the merge request
that lands task 1.
- The pipeline's `test` job log, the `lint:` and `test:` lines for both
manifests, green on each merge request. That job compiles the new crate because
it is a workspace member, so no CI edit is part of this epic.
- `git diff --stat rig-cli/tests` empty on both merge requests.

## Open decisions

None. The spec settles the crate boundary, the feature spelling, the two
exceptions that keep their bytes, and the refusal to keep a `rig_core::nix`
re-export.
