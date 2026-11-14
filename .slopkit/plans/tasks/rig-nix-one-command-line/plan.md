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

**Outcome:** one module in `rig-nix` owns the feature prefix, the argv prefix and the one spawn that applies the TLS env, so no call site names a flag, every nix invocation inherits the certificates rig trusts, and a publish whose remote prefetch fails reports the fetch and nix's output instead of rebuilding from card metadata.
**Spec:** `.slopkit/specs/janitor-nix-invocation/SPEC.md` — the single command-line module, the two-token spelling, the two byte exceptions, the env with no opt-out, pure argv builders.
**Epic:** `.slopkit/plans/epics/rig-nix-crate/plan.md`, task 2 of 2.

## Problem and evidence

Thirteen places spell the feature sentence in three shapes: seven pass two `--extra-experimental-features` pairs, four pass `"nix-command flakes"` as one token (`nix/build.rs:68`, `nix/cache.rs:47`, `nix/cache.rs:66`, `rig-runtime-core/src/session_fs.rs:444`), and two pass only `nix-command`. The CLI carries two independent `flake_update_argv` builders (`cli/commands/add.rs:132`, `cli/commands/workspace.rs:109`) that spell the same thing to the same binary.

The spawns drifted further. `apply_nix_tls` runs at four of the 11 sites (`nix/build.rs:190`, `nix/cache.rs:223`, `nix/eval.rs:370`, `registry/pull.rs:740`). The other seven spawn nix with `NIX_SSL_CERT_FILE` unset: the CLI's `flake update` in `cli/commands/add.rs:99` and `cli/commands/workspace.rs:62`, publish's prefetch, its eval check and its `hash path`, and the runtime's store copy and `path-info` (`session_fs.rs:441`, `sessions.rs:1185`).

Publish hides the cost. `fetch_locked_flake` runs `nix flake prefetch` through `.ok()?`, so a fetch that cannot verify a certificate becomes `None`, `resolve_layer_source` judges the layer to have no source, and `assert_reconstructable` refuses it with "layer '<name>' source directory is missing; cannot publish a flake archive". That fires for any layer with packages, MCP servers, models, scripts, triggers or a trigger provider, and neither message names certificates.

Five of the sites also build argv inline next to the spawn, so no test sees what they hand nix.

## In scope

- One module in `rig-nix` holding the default feature and argv prefix and the one spawn that applies the TLS env; a call site appends its subcommand and arguments.
- The two-token spelling. Four sites change bytes because of it: the runtime store copy, the two `nix copy` calls, and the `--print-out-paths` build.
- Two exceptions keep their current bytes, and the module doc says why: `path-info` against a local store root, and `hash path` on a local path.
- The seven spawns that never see the env get it, with no opt-out, and an operator-set `NIX_SSL_CERT_FILE` is left alone.
- Every argv a pure function a test can call without spawning anything, including the five inline sites.
- Publish: a failed remote prefetch reports the fetch and nix's output.
- Settling where the cache directory enters the spawn, and whether the bundle write is keyed by it.

## Out of scope

- The crate move and the import rewrite, which task 1 lands.
- A capability probe or version check for the experimental features.
- The four shell scripts under `scripts/` that also spell the flag.
- Any change to what nix evaluates, or to the materialize merge rules.
- Failure text unrelated to nix. Wording may unify where two callers differ only in punctuation, and every changed message keeps the operation it names.

## Risks and unknowns

- **A per-process memo meets a per-call directory.** `nix_bundle_path` writes the combined PEM once and memoizes it in a `OnceLock`; a cache directory passed per spawn means the second caller silently gets the first caller's bundle. Check: a test that builds two commands for two different cache directories and inspects each one's `NIX_SSL_CERT_FILE`. Fallback: key the memo by the directory.
- **A test edited to match a mistake and then read as proof.** Three existing assertions change on purpose (`nix/build.rs:275`, `nix/cache.rs:267`, `nix/cache.rs:291`); everything else in those tests must stay. Check: the `git diff` of those lines shows one token becoming two and nothing else moving, and the list of argv test names is the same before and after.
- **The runtime store copy is the one byte change nothing catches today.** Check: its assertion exists and fails against the old one-token argv before the site changes.
- **The TLS behaviour can only be inspected on CI.** Reproducing a missing CA bundle there would mean breaking the runner's trust store. Check: assertions on both `NIX_SSL_CERT_FILE` and `SSL_CERT_FILE` of the built `Command`, plus a case where `NIX_SSL_CERT_FILE` is already set and the spawn leaves it alone.
- **Unifying the spawn's return shape can change a label.** Check: the CLI integration suite and the publish failure output both still name the operation they failed.

## Dependencies

Task 1 (`rig-nix` exists, and callers name it). Nothing else.

## Approach

Put the prefix and the spawn in one module inside `rig-nix`. A call site builds its argv from the prefix plus its own pieces and hands the whole argv to the spawn, which sets the env and returns the child's output; callers keep their own label and return type. Where an argv is inline at the spawn today, extract the builder first, so the bytes are under a test before they change. For publish, let a prefetch failure carry its detail outward instead of collapsing into `None`, so the operator sees the fetch and nix's words rather than the downstream "source directory is missing" refusal.

Rejected: a builder type or proc macro per subcommand. Thirteen call sites do not need a DSL, and the surface would grow past the six tokens it replaces.

## Acceptance criteria

- A developer adding a nix feature flag edits one module, and every nix command rig runs picks it up. No other file in the tree spells the flag.
- A developer adding a nix call writes a function that returns argv, and its test runs on a machine with no nix binary.
- On a host whose nix has no CA file of its own, `rig publish`, `rig add` and `rig workspace update` either complete a `git+https://` fetch or fail with nix's own message. When the operator already set `NIX_SSL_CERT_FILE`, rig leaves that value alone.
- `rig publish` of a layer whose source is a locked `git+https://` input, when that fetch fails, reports the fetch and nix's output, and does not report "source directory is missing; cannot publish a flake archive" for a layer with packages.
- `rig add`, `rig workspace update`, `rig publish`, `rig build`, `rig card` and a session create hand nix the same argv as before the epic, except the four one-token sites, which now carry two tokens.
- `path-info` against a local store root and `hash path` on a local path keep their shorter argv, and the module doc says why.
- Two spawns given two different cache directories each point nix at their own bundle.

## Proof

- `grep -rn "extra-experimental-features" --include=*.rs rig-cli/src runtime-rs/crates` returns the command-line module and its own tests, nothing else, with the four `scripts/` hits listed as considered and out of scope.
- The argv test run, listing every nix argv test by name; the `git diff` of the three assertions changing to two tokens; and the new `session_fs` store-copy assertion, written before that site changed.
- The TLS unit tests: both env names on the built `Command`, the already-set case left alone, and the two-directory case.
- The publish failure: a stub `nix` on `PATH` whose `flake prefetch` branch prints a curl certificate error and exits 1, against a layer whose source is a locked `git+https://` input, with the command's output pasted. Where a host or container without a system CA file is reachable, that run pasted instead.
- The `test` job log from this merge request: `lint:` and `test:` lines green for both manifests.
- `git diff --stat rig-cli/tests` empty, plus the CLI integration suite's own pass line.

## Open decisions

One choice is the developer's, and task 1 deliberately did not settle it: whether the cache directory enters the spawn once when the crate is first used, or the once-per-process bundle write is keyed by the directory. Either works; the two-directory proof is what separates a correct pick from a silent one.
