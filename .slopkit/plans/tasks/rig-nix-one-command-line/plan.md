---
title: One nix command line, and the CA bundle on every spawn
status: "status::draft"
kind: task
parent: rig-nix-crate
spec: janitor-nix-invocation
source_mr_iid: 86
split_from_mr_iid: 86
mr_iid: 88
---
# Task: One nix command line, and the CA bundle on every spawn

**Outcome:** one module in `rig-nix` spells the feature flags, composes every
nix argv, and is the only place a nix child is created, so a new flag or a new
call is one edit and no invocation can start without the CA bundle. A publish
whose locked remote input cannot be fetched reports the fetch and nix's own
output instead of telling the operator the layer has no source.

**Spec:** `.slopkit/specs/janitor-nix-invocation/SPEC.md` — the single
command-line module, the two-token spelling, the two commands that keep their
bytes and why, the env with no opt-out, argv as pure builders, and the
publisher that stops swallowing.
**Epic:** `.slopkit/plans/epics/rig-nix-crate/plan.md`, task 2 of 2.

## Problem and evidence

Thirteen places spell the feature sentence, in three shapes. Seven pass two
`--extra-experimental-features` pairs; four pass `"nix-command flakes"` as one
token, and those four are the only argv whose bytes this task changes. Two pass
`nix-command` alone: the runtime's `path-info` against a local store root, and
publish's `hash path` on a local path. The CLI also carries two builders for the
same `flake` subcommand family that differ in body — one public, resolving an
input name in a working directory, one private, taking a flake path and a lock
or override shape — and both spell the flags themselves.

The spawns drifted further apart. `apply_nix_tls` runs at four of the eleven
sites: the build, the cache copy, the eval, and the registry's metadata and
prefetch. The other seven create the child with `NIX_SSL_CERT_FILE` unset: the
CLI's two `flake update` calls, publish's prefetch, its eval check and its
`hash path`, and the runtime's store copy and `path-info`. On a host whose nix
has no CA file of its own, the three of those that fetch, and publish's prefetch
above all, run libcurl with no bundle.

Publish hides it. `existing_layer_source` finds no directory, so
`prefetch_locked_layer_input` tries the locked input — and that function returns
`Option<PathBuf>`, so every way the fetch can fail becomes `None`:
`resolve_nix().ok()?` for a missing binary, `run_nix_json(…).ok()?` for a
non-zero exit, the parse in the same expression for unreadable JSON, and
`parsed.store_path?` for an answer with no store path in it. The caller then
judges the layer to have no source and reaches `assert_reconstructable`, which
refuses any layer with packages, MCP servers, models, scripts, triggers or a
trigger provider: "layer '<name>' source directory is missing; cannot publish a
flake archive". Nothing in that sentence mentions a fetch, a certificate, or
nix's own message, which the spawn had captured and dropped.

Two traps sit beside that one. The same file's layer-archive path prefetches a
*local* `path:` ref through the same `.ok()` and then falls back to
`nix hash path`; that fallback is legitimate and must keep swallowing. And the
runtime's store copy runs nix with `.status()`, so nix's stderr reaches the
runtime log today; a spawn that captures output and discards it would quietly
remove the only diagnostic a failed copy has.

Five of the sites build their argv inline at the spawn, so no test sees what
they hand nix: the runtime's store copy, the runtime's `path-info`, publish's
eval check, publish's `hash path`, and the registry's `flake metadata`.

Line numbers cited by the epic are from `main` before task 1; after the move the
same bodies live in `runtime-rs/crates/rig-nix/src/` and keep their module
names.

## In scope

- One module owns the default prefix (two tokens per flag), a narrower prefix for
  the two commands that need only `nix-command`, and the one spawn. Its doc says
  what the prefix is, why two tokens, why those two exceptions exist, and that
  the TLS env has no opt-out.
- The four one-token argv change bytes. The two `nix-command`-only argv keep
  theirs exactly.
- Every spawn applies the TLS env, including the seven that never have. An
  operator's non-empty `NIX_SSL_CERT_FILE` is left alone; an empty one counts as
  unset.
- The cache directory the bundle is written under enters the spawn as an
  argument, and the once-per-process bundle write is keyed by that directory.
- Every argv is a pure builder a test can call with no nix binary and no child
  process, including the five inline sites, each tested before its bytes change.
- The two `flake update` shapes are built by one builder: `update` on a working
  directory plus input name, `update` on a flake path, and `lock` with
  `--override-input`, with the argv unchanged.
- Publish reports a locked-input fetch that ran and failed, naming the layer, the
  ref, and nix's output. Only the absence of a remote input to fetch falls
  through to materializing a layer from its eval export.
- The runtime's two best-effort nix calls keep failing softly — a failed store
  copy still yields a session without the store nix — and the copy's reason
  reaches the runtime log.

## Out of scope

- The crate move and the import rewrite; task 1 lands them and this plan assumes
  callers already name `rig_nix`.
- A capability probe or version check for the experimental features.
- The four shell scripts under `scripts/` that also spell the flag.
- Any change to what nix evaluates, and to the materialize merge rules.
- The local `path:` prefetch and its `nix hash path` fallback in the layer
  archive.
- Failure text unrelated to nix. Where two callers differ only in punctuation,
  wording may unify, and every changed message keeps the operation it names.
- A new environment variable, config key, or file layout for the cache
  directory or the bundle.
- Adding or removing a nix invocation. The set of eleven stays.

## Risks and unknowns

- **A single memo meets a per-call directory.** One `OnceLock` bundle path plus a
  per-spawn directory hands the second caller the first caller's bundle, silently
  and only for a rig that ever uses two cache directories. Check: two spawns with
  two directories, each child's env asserting a bundle under its own directory,
  each file containing that directory's write. Fallback: none needed — the memo
  is keyed by the directory (settled below), so this is the property to prove,
  not to discover.
- **A test edited to match a mistake and then read as proof.** Three existing
  assertions change on purpose. Check: the diff of those three shows one token
  becoming two and nothing else moving, and the argv test-name list is identical
  before and after.
- **The runtime store copy is the one byte change nothing catches today.** The
  epic's split relies on it being the only site with neither a test nor an
  assertion. Check: its argv test exists and fails against the old one-token argv
  before the site changes; the red run is in the MR, not in a commit message.
- **The TLS assertion can pass for the wrong reason, or fail for the host's.**
  A test that reads the process trust store asserts "env is set" only on a
  machine that has CA files, and on a machine with none it proves nothing; it
  also cannot change what the once-per-process collection read. Check: the env
  step is exercised with trust fragments passed in, so it holds on a host with no
  CA file, and one case runs off the real collection to prove the wiring. The
  override and the two-directory cases use the same seam.
- **A unified spawn can lose the store copy's stderr.** Check: the copy's caller
  keeps a failing copy quiet in the *session* outcome but logs nix's output
  through the runtime log, so the diagnostic the inherited stream used to carry
  survives; the branch is two lines and the diff shows it. Fallback: leave that
  one site inheriting stderr and say so in the module doc.
- **Reporting the fetch can turn a publish that used to succeed into a failure.**
  A skill-only layer whose lock names a remote input that cannot be fetched
  currently falls through and publishes from its eval export. The spec decides
  this: report the fetch. Check: a layer whose lock has no node for it still
  materializes, and the MR body names the removed fallback and its remedy
  (fix the network, or set `NIX_SSL_CERT_FILE`).
- **New failure text can carry a credential.** A locked URL may embed a token,
  and nix prints the ref it fetched. Check: the message names the layer and the
  ref as the lock holds it, and only to the operator's terminal; nothing new is
  written into a card, an archive, or a request.
- **The `flake update` unification changes an argv by accident.** The two bodies
  build `update <name>` in a working directory and `update|lock <path>` with an
  optional override. Check: an argv test per shape, and the two CLI messages
  still name the layer and the flake directory they failed on.

## Dependencies

Task 1 must have landed: the module lives in `rig-nix`, and after the move
`rig-runtime-core` and the CLI depend on `rig-nix` directly. If the surface this
task adds needs a dependency edge that task 1 did not create, both
`runtime-rs/Cargo.lock` and `rig-cli/Cargo.lock` are committed with it.

Nothing else. No CI edit: `rig-nix` is a workspace member, so the existing
`lint:` / `test:` loop covers it. No version bump: no HTTP, API or attach
contract changes. The pinned nightly and `scripts/check-rust-toolchain.sh` are
untouched.

## Approach

Shape the module around three exports and one decision.

The **prefix** carries the binary first, as every builder does today, so
`argv[0]` stays the binary and the existing callers and tests keep their shape.
It carries the two flag pairs, spelled once. The **narrower prefix** for
`path-info` and `hash path` is a second named function, not a parameter every
call site passes, and the module doc records why those two are local-only
commands that never needed flakes.

The **spawn** takes the argv, the cache directory, and an optional working
directory, and returns the child's output, so each caller keeps its own label
and return type. Configuring a `Command` is a separate step from running it,
taking the trust fragments as an argument: that is what lets the TLS assertion
hold on a machine with no CA file and lets the two-directory case exist at all.
The bundle write stays once-per-directory and lazily before the spawn; a write
that fails leaves the env unset and the spawn proceeds, as today, because a
rig that cannot write its cache must still run nix. A non-empty
`NIX_SSL_CERT_FILE` in the environment wins over all of it.

**The cache directory is an argument, and the memo is keyed by it.** The crate
cannot read rig's config, so the directory has to arrive from the caller either
way; passing it per spawn and keying the write by it are one decision, not two,
and it is the only shape where a second directory in the same process cannot
silently get the first bundle. Rejected: a process-global setter called once at
startup. It saves one argument per call site, and buys a value no test can
re-set, an initialization order to get wrong, and exactly the silent-wrong-bundle
failure the epic flagged. The call sites already resolve paths; the value is a
cheap environment read, against a process spawn.

**Publish stops collapsing its fetch.** The locked-input path has one question
with two answers: no remote input to fetch — no lock, no node, a `path` node that
does not exist — which falls through as it does today, and a fetch that ran and
did not produce a usable source tree, which returns its detail. Missing nix, a
non-zero exit, unreadable JSON, no store path, and a store path without a
`flake.nix` are all the second answer, because in each the operator can act and
none of them is "the layer has no source". The detail goes through the existing
process-detail rule so nix's words are quoted, and the message names the layer
and the ref. Nothing else in the publish path changes: the local `path:`
prefetch with its `nix hash path` fallback is a different call and keeps
swallowing.

**One builder for the `flake` family.** It takes the subcommand, the target, and
the optional input override; the two CLI commands call it and keep their own
working directory and their own failure message. That is a function of the
pieces those two already hold, not a type hierarchy.

**Order.** Extract the five inline builders with their tests first, then change
the four one-token argv, then hand every spawn the env. Each step is readable
on its own and the byte change has an assertion before it moves.

## Acceptance criteria

- A developer adding a nix feature flag edits one module, and every nix command
  rig runs picks it up; no other file in the tree spells the flag.
- A developer adding a nix call writes a function that returns argv, and the
  test for it runs on a machine with no nix binary.
- `rig add`, `rig workspace update`, `rig publish`, `rig build`, `rig card`,
  `rig pull` and a session create hand nix the same argv as before this task,
  except the four one-token sites, which now carry two tokens.
- `path-info` against a local store root and `hash path` on a local path hand nix
  the argv they hand it today.
- Every nix child rig creates carries `NIX_SSL_CERT_FILE` and `SSL_CERT_FILE`
  pointing at rig's bundle under the caller's cache directory. When the operator's
  environment already holds a non-empty `NIX_SSL_CERT_FILE`, neither variable is
  set on the child, and the operator's value passes through untouched.
- Two nix children created in one process with two different cache directories
  each name a bundle under their own directory, and each file holds that
  directory's write.
- When rig cannot write the bundle — an unwritable or unusable cache path — the
  nix child still runs, with no bundle variables set, and the command it belongs
  to does not fail because of the write.
- `rig publish` of a layer whose lock names a remote input that cannot be fetched
  fails with the layer, the ref, and nix's own output, and never reports "source
  directory is missing; cannot publish a flake archive" for that layer.
- A layer whose lock has no entry for it, or a `path` entry that does not exist,
  publishes exactly as it does today.
- `rig add` and `rig workspace update` still fail with a message naming the layer
  and the flake directory, and their `flake update` / `flake lock` argv is
  unchanged.
- A failed best-effort store copy still leaves a usable session, and its reason
  reaches the runtime log.

## Proof

- The grep, pasted with its result: `grep -rn "extra-experimental-features"
  --include=*.rs rig-cli/src runtime-rs/crates` returns the command-line module
  and its own tests, nothing else. The four `scripts/` hits are listed as
  considered and out of scope.
- The argv test run listing every nix argv test by name, before and after, with
  the two lists compared; the diff of the three changed assertions; and the new
  store-copy assertion shown red against the old one-token argv.
- The TLS unit tests, each printed with its name: fragments passed in produce
  both variables on the built `Command` and a bundle whose content is those
  fragments; no fragments produce no variables; a set `NIX_SSL_CERT_FILE` is left
  alone and `SSL_CERT_FILE` is not set; a bundle path that cannot be written
  produces no variables and no error; two directories produce two distinct
  bundles. One case runs off the process-wide collection to prove the real
  wiring.
- The publish failure: a stub `nix` ahead of the real one on the child's `PATH`
  whose `flake prefetch` branch prints a curl certificate error to stderr and
  exits 1, against a layer whose lock names a `git+https://` input and whose
  package list is non-empty. The command's stderr is pasted, and the same layer
  with no lock node is published in the same run to show the fall-through still
  happens. If this rides in the CLI integration suite, the MR body says so and
  narrows the epic's "no test diff" line to "no existing integration test
  changes".
- The `flake update` argv for all three shapes, and the two CLI failure messages
  from the suite's own output.
- The `test` job log from this merge request, with the `lint:` and `test:` lines
  green for both manifests, since that job is where "the new crate needs no CI
  edit" is settled.
- The runtime log line from a failed store copy, where one can be produced
  without a live session; otherwise the diff of that branch, said plainly as the
  weaker evidence it is.

## Open decisions

None. The cache-directory question the epic deferred is settled in the approach:
the directory arrives with each spawn and the bundle write is keyed by it. Word
choice in the new publish failure belongs to the developer.
