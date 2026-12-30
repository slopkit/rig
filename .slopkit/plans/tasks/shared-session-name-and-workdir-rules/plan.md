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
**Spec:** [SPEC.md](../../specs/janitor-shared-session-rules/SPEC.md).

## Problem and evidence

The CLI and the runtime each keep their own copy of two pure rules, and nothing compares the copies.

- **Session names.** `rig-cli/src/cli/commands/run.rs` holds a local name module whose comment says it mirrors the runtime's `image_name_base` in `runtime-rs/crates/rig-runtime-core/src/session_names.rs`. The two disagree on inputs the runtime accepts: `host.io/tags/x` derives `host.io` in the runtime and `x` in the CLI. The CLI resolves an existing session name before creating one, and picks the new session name when none exists, so a divergence in the runtime rule makes `rig run` look up or request a name the runtime never allocated. Four CLI tests and three runtime tests cover the copies, and none compares them.
- **Guest workdir roots.** `rig-cli/src/cli/commands/run.rs` keeps its own 14-entry reserved-top-level list and a boolean admission predicate; `runtime-rs/crates/rig-runtime-core/src/bwrap.rs` keeps the authoritative 14 entries and the full refusal rule. The lists match today only by editing both. A sandbox top-level mount added or removed on one side leaves the CLI accepting a workdir the runtime refuses, or dropping a custom workdir the runtime would accept, with no build error.

## In scope

- One shared session-name rule in `rig-core`, taking the input string and returning the derived name or a clear refusal, applying the runtime's current derivation. The runtime keeps accepting every form it accepts today.
- The CLI calls the shared name rule first and applies its existing fallback only when the rule refuses, so every fallback result stays as it is today. Where the CLI's current parser and the runtime derivation disagree on an input the runtime accepts, the runtime result wins.
- The task enumerates every current CLI result that changes under this rule, with the shared rule's reason, and pins each at its new value in the parity table. `host.io/tags/x` deriving `host.io` is the first entry.
- One shared guest-workdir rule in `rig-core` owning the reserved top-level names and the check that a path is not the sandbox root, a reserved top-level directory or the agent home. It returns a decision with a named reason, so the runtime keeps its exact error wording and the CLI keeps its boolean.
- The runtime keeps its extra rules for empty and relative segments, the default workdir and home mappings. The CLI keeps its current result for every path it accepts or refuses today.
- Runtime callers keep their existing import paths: names moved out of `rig-runtime-core` are re-exported at the old module path, and every existing public name and signature stays.
- One parity table of forms both callers accept — bare name, tag, registry path, card URL and digest — asserting the shared rule returns the runtime's name, plus a parity check over the shared reserved list and a case for a path under `/home/agent`. The one path where the callers disagree, `/home/agent/workdir`, is pinned with the runtime accepting it and the CLI refusing it.

## Out of scope

- Changing the runtime's session-name derivation for any input, or which image references it accepts. The CLI name changes only where its parser disagreed with the runtime today; those results are listed and pinned, not chosen one by one.
- Changing which workdir paths are allowed, adding or removing a reserved root, or changing the sandbox mount layout.
- Changing CLI flags, the session API, persisted fields, error wording or the default workdir name.
- Moving `bwrap`, the session namespace code, the session secret code or the rest of `run.rs` into another module or crate.
- Making the CLI depend on `rig-runtime-core`, adding a new crate for names, or add any new dependency or lockfile change.

## Risks and unknowns

- **A runtime error message is reworded while the refusal moves.** The CLI's fallback and the runtime's diagnostics are user-visible. The check is the runtime workdir refusal tests and every error assertion around workdir admission: the messages must be byte-for-byte as they are now. Fallback: keep the message construction inside the runtime caller, and have the shared rule return only the named reason (root, reserved top-level with the directory name, agent home).
- **A path with an unnormalized segment changes side.** Empty or relative segments, the default workdir and home mappings are runtime-only today. Moving the shared check must not accidentally route those paths through it differently. The check is the existing CLI path predicate tests and the runtime workdir tests, plus the pinned `/home/agent/workdir` case. Fallback: keep the extra rules in the runtime caller around the shared decision.
- **A fallback CLI input starts refusing or changes name when the rule rejects it.** The CLI's tag-stripping fallback handles inputs the shared rule refuses (empty input, non-alphanumeric leaf); every such fallback result must stay as today. The check is the existing CLI name tests for untouched fallback inputs, unchanged. Fallback: call the shared rule first, fall back only on `Err`, and pin the fallback tests.
- **The list of changed CLI names is incomplete or guessed.** A recorded disagreement that is not asserted leaves a silent CLI change. The check is a table that derives each CLI input through the old and new rules, includes every input where they differ, and pins the new result with the shared rule's reason. Fallback: derive the complete list from the old CLI parser's tests and branches before deleting the mirror module.
- **A shared rule drifts from a caller in a way the parity table misses.** The check is the parity table through the shared rule plus a parity assertion over the shared reserved list, so adding a root updates the shared list without a second test edit. Fallback: extend the table case rather than adding a second copy.

## Dependencies

None. It starts from the current main branch; the spec has merged.

## Approach

Put both pure rules in `rig-core`, the library the CLI and `rig-runtime-core` already depend on. Rejected: importing `rig-runtime-core` from the CLI, which crosses the product boundary that keeps the CLI an API client; and a new crate for two small dependency-free rules with no separate test command or release cadence.

The session-name rule takes the input string and returns the derived name or a refusal, implementing the runtime derivation. The CLI calls it first and runs its existing tag-stripping fallback only when the rule refuses. The workdir rule owns the reserved top-level names and the root/reserved/home check, returning a decision with a named reason; the runtime maps the reason to its existing message and keeps its extra absolute/segment/default-workdir rules; the CLI maps the decision to its boolean.

Migration order, each step compiling and passing the existing tests before the next: move the reserved-root decision into the shared library first, switch the runtime refusal and the CLI predicate to it, then delete the CLI list and predicate; move the session-name rule next, keeping the old runtime path as a re-export; switch `rig run` last and delete its local mirror module.

## Acceptance criteria

- Given a maintainer changing how an image reference or card URL becomes a session name, when they edit the shared rule in `rig-core`, then both the CLI and the runtime derive the new name without a second edit.
- Given `host.io/tags/x` and every other input where the CLI parser and the runtime derivation disagreed, when `rig run` derives a session name, then it uses the runtime derivation (`host.io` for the first), and the parity table pins each changed result with its reason.
- Given any input the runtime accepts today, when the shared name rule derives a name, then it returns the runtime's current name; given an input the runtime refuses and the CLI's fallback handles, then the CLI keeps its current fallback result.
- Given a maintainer adding or removing a top-level sandbox directory, when they edit the shared reserved list, then the CLI and runtime decisions move together without a second edit.
- Given a path that is the sandbox root, a reserved top-level directory or under the agent home, when the runtime refuses it, then the refusal message is byte-for-byte what it is today, and the CLI refuses the same path today as before.
- Given `/home/agent/workdir`, when the runtime checks it, then it is accepted as the default layout; when the CLI checks it, then it is refused, unchanged by this work and pinned.
- Given the runtime's public surface, when a caller imports names from their old module paths, then they compile and behave as before; no existing public name or signature is removed, and no CLI flag, config key, HTTP response, persisted field or error message changes.
- Given the finished change, the CLI's local name module and duplicate reserved-root list are deleted, and every existing test name still runs.

## Proof

- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-core -p rig-runtime-core -p rig-runtime`: the shared-name parity table, the changed-CLI-result entries, the workdir parity case and existing name/workdir tests pass.
- `cargo test --manifest-path rig-cli/Cargo.toml` (or the workspace test command covering `rig-cli`): the existing CLI command tests pass with unchanged fallback assertions, plus the pinned changed-name results.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core -p rig-runtime -- --list` before and after shows the same runtime test names, with the old import paths compiling.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` are green; no dependency or lockfile change appears in the diff.
- A search shows the CLI's mirror name module and the 14-entry reserved-root copy are gone from `rig-cli`.

## Open decisions

None.
