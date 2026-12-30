---
title: One rule for session names and guest workdir roots
status: "status::draft"
kind: task
spec: janitor-shared-session-rules
source_mr_iid: 286
split_from_mr_iid: 286
mr_iid: 302
---
# One rule for session names and guest workdir roots

**Outcome:** session-name derivation and guest-workdir admission each have one owner in `rig-core`, used by both the CLI and the runtime. The CLI's mirrored name module and duplicate reserved-root list are gone. The runtime's public names and error wording stay as they are, and both programs derive the same session name and the same workdir decision from one rule.
**Spec:** [SPEC.md](../../../specs/janitor-shared-session-rules/SPEC.md).

## Problem and evidence

The CLI and the runtime each keep their own copy of two pure rules, and nothing compares the copies.

- **Session names.** `rig-cli/src/cli/commands/run.rs` holds a local name module whose comment says it mirrors the runtime's `image_name_base` in `runtime-rs/crates/rig-runtime-core/src/session_names.rs`. The two disagree on inputs the runtime accepts, in four classes:
  - a `/tags/` or `/digests/` marker in a ref the CLI's card parser does not accept: `host.io/tags/x` and `https://host.io/tags/x` derive `host.io` in the runtime and `x` in the CLI, `s3://bucket/x/digests/sha256-…` derives `x` against the CLI's digest leaf;
  - characters the runtime filters out of the leaf: `deepwriter!` is `deepwriter` in the runtime and `deepwriter!` in the CLI; the same holds for inner whitespace;
  - an `@` suffix: `deepwriter@local` and `ghcr.io/acme/deepwriter@local` are `deepwriter` in the runtime, while the CLI's fallback keeps `deepwriter@local`;
  - repeated trailing slashes: `deepwriter//` is `deepwriter` in the runtime and the CLI's fallback returns an empty string.

  The CLI resolves an existing session name before creating one, and picks the new session name when none exists, so a divergence in the runtime rule makes `rig run` look up or request a name the runtime never allocated. Four CLI tests and three runtime tests cover the copies, and none compares them.
- **Guest workdir roots.** `rig-cli/src/cli/commands/run.rs` keeps its own 14-entry reserved-top-level list and a boolean admission predicate; `runtime-rs/crates/rig-runtime-core/src/bwrap.rs` keeps the authoritative 14 entries and the full refusal rule. The lists match today only by editing both. A sandbox top-level mount added or removed on one side leaves the CLI accepting a workdir the runtime refuses, or dropping a custom workdir the runtime would accept, with no build error. The two checks agree on every path tested today except `/home/agent/workdir`, which the runtime accepts as the default layout and the CLI refuses as under the agent home.

## In scope

- One shared session-name derivation rule in `rig-core`, taking the input string and returning the derived name or a clear refusal, applying the runtime's current derivation. Only derivation moves: the runtime's allocation helper, NATO-sibling check and name series are not copied anywhere and stay where they are. The runtime keeps accepting every form it accepts today, and its old module path still exposes `image_name_base` with the same signature.
- The CLI calls the shared name rule first and applies its existing tag-stripping fallback only when the rule refuses, so every fallback result stays as it is today (for example an empty input still yields the CLI's current empty name, and an all-punctuation leaf still yields that leaf). Where the CLI's current parse and the runtime derivation disagree on an input the runtime accepts, the runtime result wins; the four classes above are the changed results, each pinned at its new value in the parity table with the shared rule's reason.
- One shared guest-workdir rule in `rig-core` owning the reserved top-level names and the check that an absolute path is not the sandbox root, a reserved top-level directory or the agent home. It returns a decision with a named reason, so the runtime keeps its exact error wording and the CLI keeps its boolean.
- The callers keep their extra rules: the runtime keeps the non-absolute/empty/relative-segment checks, the default-workdir exception (`/home/agent/workdir` accepted) and the home-mapping rules; the CLI keeps its refusal of non-absolute paths and its current result for every path it accepts or refuses today.
- Runtime callers keep their existing import paths: names moved out of `rig-runtime-core` are re-exported at the old module path, and every existing public name and signature stays.
- One parity table of forms both callers accept — bare name, tag, registry path, card URL and digest — asserting the shared rule returns the runtime's name, plus a parity check over the shared reserved list and a case for a path under `/home/agent`. The one path where the callers disagree, `/home/agent/workdir`, is pinned with the runtime accepting it and the CLI refusing it.

## Out of scope

- Changing the runtime's session-name derivation for any input, or which image references it accepts. The CLI name changes only where its parser disagreed with the runtime today; those results are listed and pinned, not chosen one by one.
- Changing which workdir paths are allowed, adding or removing a reserved root, or changing the sandbox mount layout.
- Changing CLI flags, the session API, persisted fields, error wording or the default workdir name.
- Moving `bwrap`, the session namespace code, the session secret code or the rest of `run.rs` into another module or crate.
- Making the CLI depend on `rig-runtime-core`, adding a new crate for names, or any new dependency or lockfile change.

## Risks and unknowns

- **The workdir gate widens while the rule moves (security).** The shared check is the sandbox's admission gate for a client-supplied cwd, so a refusal lost or a reordered default-workdir exception would let a session bind a workdir over the sandbox's own directories. The check is the existing runtime refusal tests for `/`, reserved roots, `/home/agent` and unnormalized segments, the parity case over the shared list, and the pinned `/home/agent/workdir` decision on both sides.
- **A runtime error message is reworded while the refusal moves.** The CLI's fallback and the runtime's diagnostics are user-visible. The check is the runtime workdir refusal tests and every error assertion around workdir admission: the messages must be byte-for-byte as they are now. Fallback: keep the message construction inside the runtime caller, and have the shared rule return only the named reason (root, reserved top-level with the directory name, agent home).
- **A path with an unnormalized segment changes side.** Non-absolute paths, empty or relative segments, the default workdir and home mappings are runtime-only today. Moving the shared check must not route those paths through it differently; the CLI must keep its boolean for every path it decides today. The check is the existing CLI path predicate tests and the runtime workdir tests, plus the pinned `/home/agent/workdir` case. Fallback: keep the extra rules in the runtime caller around the shared decision and keep the CLI's pre-checks before calling it.
- **A fallback CLI input starts refusing or changes name when the rule rejects it.** The CLI's tag-stripping fallback handles inputs the shared rule refuses (empty input, non-alphanumeric leaf); every such fallback result must stay as today, and the CLI wrapper keeps its infallible signature so call sites do not change. The check is the existing CLI name tests for untouched fallback inputs, unchanged, plus pinned cases for a refused input (empty string, punctuation-only leaf). Fallback: call the shared rule first, fall back only on `Err`, and pin the fallback tests.
- **The list of changed CLI names is incomplete or guessed.** The four disagreement classes above came from comparing the old parser's branches with the runtime rule; a recorded disagreement that is not asserted leaves a silent CLI change. The check is a table that derives each input through the old and new CLI rules over the existing CLI test inputs plus one input per class, asserts the new value and the shared reason, and shows no other existing input moved. Fallback: derive the complete list from the old CLI parser's branches and tests before deleting the mirror module.
- **A shared rule drifts from a caller in a way the parity table misses.** The check is the parity table through the shared rule plus a parity assertion over the shared reserved list, so adding a root updates the shared list without a second test edit. Fallback: extend the table case rather than adding a second copy.

## Dependencies

None. Both crates already depend on `rig-core`; the change adds no dependency and no lockfile entry. It starts from the current main branch; the spec has merged.

## Approach

Put both pure rules in `rig-core`, the library the CLI and `rig-runtime-core` already depend on. Rejected: importing `rig-runtime-core` from the CLI, which crosses the product boundary that keeps the CLI an API client; and a new crate for two small dependency-free rules with no separate test command or release cadence.

The session-name rule takes the input string and returns the derived name or a refusal, implementing the runtime derivation. The CLI calls it first and runs its existing tag-stripping fallback only when the rule refuses. The workdir rule owns the reserved top-level names and the root/reserved/home check for an absolute path, returning a decision with a named reason; the runtime maps the reason to its existing message and keeps its extra non-absolute/segment/default-workdir/home-mapping rules; the CLI maps the decision to its boolean.

Migration order, each step compiling and passing the existing tests before the next: move the reserved-root decision into the shared library first, switch the runtime refusal and the CLI predicate to it, record the parity assertions, then delete the CLI list and predicate; move the session-name rule next, keep the old runtime path as a re-export and its tests calling through it, record the old-vs-new CLI table, then switch `rig run` and delete its local mirror module.

## Acceptance criteria

- Given a maintainer changing how an image reference or card URL becomes a session name, when they edit the shared rule in `rig-core`, then both the CLI and the runtime derive the new name without a second edit.
- Given `host.io/tags/x`, `https://host.io/tags/x`, `s3://bucket/x/digests/sha256-…`, `deepwriter!`, `deepwriter@local`, `ghcr.io/acme/deepwriter@local`, `deepwriter//` or any other input where the old CLI parser and the runtime derivation disagreed, when `rig run` derives a session name, then it uses the runtime derivation (`host.io`, `host.io`, `x`, `deepwriter`, `deepwriter`, `deepwriter`, `deepwriter`), and the parity table pins each changed result with its reason while no existing CLI test input changes.
- Given any input the runtime accepts today, when the shared name rule derives a name, then it returns the runtime's current name; given an input the runtime refuses and the CLI's fallback handles, then the CLI keeps its current fallback result.
- Given a maintainer adding or removing a top-level sandbox directory, when they edit the shared reserved list, then the CLI and runtime decisions move together without a second edit, and a parity assertion over the list checks the runtime's refusal for each entry.
- Given a path that is the sandbox root, a reserved top-level directory or the agent home, when the runtime refuses it, then the refusal message is byte-for-byte what it is today, and the CLI refuses the same path today as before.
- Given `/home/agent/workdir`, when the runtime checks it, then it is accepted as the default layout; when the CLI checks it, then it is refused, unchanged by this work and pinned.
- Given the runtime's public surface, when a caller imports names from their old module paths, then they compile and behave as before; no existing public name or signature is removed, and no CLI flag, config key, HTTP response, persisted field or error message changes.
- Given the finished change, the CLI's local name module and duplicate reserved-root list are deleted, and every existing test name still runs.

## Proof

- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-core -p rig-runtime-core -p rig-runtime`: the shared-name parity table, the changed-CLI-result entries, the workdir parity case and existing name/workdir tests pass.
- `cargo test --manifest-path rig-cli/Cargo.toml`: the existing CLI command tests pass with unchanged fallback assertions, plus the pinned changed-name results and the refused-fallback cases.
- Before deleting the mirror module, a test compares the old CLI rule with the shared rule over the existing CLI name test inputs and one input per disagreement class, listing every differing result and pinning it; after deletion, the parity table carries the pinned list.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core -p rig-runtime -- --list` before and after shows the same runtime test names, with the old import paths compiling.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` are green; no dependency or lockfile change appears in the diff.
- A search shows the CLI's mirror name module and the 14-entry reserved-root copy are gone from `rig-cli`.

## Open decisions

None.
