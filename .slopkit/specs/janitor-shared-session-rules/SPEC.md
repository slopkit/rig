---
mr_iid: 286
---
# One rule for session names and guest workdir roots

## Problem Statement

Two rules that decide how a local run names and places a session are copied
between the CLI and the runtime. The CLI copies them because the product rule
in [`AGENTS.md`](../../../AGENTS.md) keeps the CLI from depending on the
runtime crate, but both programs already link the shared `rig-core` crate,
which owns image-reference parsing and the session wire types.

- **Session name from an image reference.** The CLI's local module in
  [`run.rs`](../../../rig-cli/src/cli/commands/run.rs) has its own name
  derivation for `rig run`, with a comment saying it mirrors the runtime's
  `image_name_base`, which lives in
  [`session_names.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_names.rs).
  The CLI resolves an existing session name before creating one, and picks the
  new session name when none exists. The runtime uses its copy to allocate
  names. The two algorithms have separate tests, four on the CLI side, and no
  test compares them. A parsing change for a card URL, tag, digest or
  suffix can land on one side only, so `rig run` looks for a session name the
  runtime never allocated, or asks the runtime for a name it treats differently.
- **Guest workdir roots.** The CLI keeps a 14-entry list of reserved top-level
  directories and a boolean admission check in the same file. The runtime keeps
  what it describes as the authoritative copy in
  [`bwrap.rs`](../../../runtime-rs/crates/rig-runtime-core/src/bwrap.rs), with
  the same 14 entries and the full refusal rule. The lists are equal today only
  by editing both. If the sandbox gains or drops a top-level mount in the
  runtime copy, the CLI still accepts a workdir the runtime refuses, or drops a
  custom workdir the runtime would accept, and a session create fails or
  changes the user's workdir without a build error.

The copies have different callers but one decision each. Every change to
session naming or the sandbox layout reopens both crates, and no check keeps
the copies together.

## Solution

Session-name derivation and guest-workdir admission each have one owner in the
shared library both programs use. The CLI's local name module and duplicate
reserved-root list disappear, and the runtime keeps its public names and its
diagnostic text. A maintainer changing a session-name form or a sandbox
reserved root edits one rule and both programs move together.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one shared home for two existing pure rules, no new crate or
  dependency, one cross-crate diff with behavior pinned by the existing tests.

## User Stories

1. As a maintainer changing how an image reference or card URL becomes a
   session name, I want one rule used by the CLI and the runtime, so I do not
   have to find and edit a copy on the other side of the product boundary.
2. As a maintainer changing which top-level directories the sandbox needs, I
   want one list read by the CLI and the runtime, so a new sandbox directory
   cannot leave `rig run` with a workdir the runtime refuses.
3. As a person running `rig run`, I want the CLI to look up and create the same
   session names as today and to send the same guest workdir for every current
   path, so the cleanup changes nothing I see.
4. As a reviewer, I want the runtime's public names and error messages to stay
   as they are, and the shared rules to carry tests, so I can verify the move
   without reading the runtime and CLI side by side.

## Implementation Decisions

- Put both pure rules in `rig-core`, the library the CLI and `rig-runtime-core`
  already depend on. Do not make the CLI depend on `rig-runtime-core`: the CLI
  talks to a runtime over its API and never embeds one. Do not add a new crate
  for two small rules with no dependencies, test command or release cadence of
  their own.
- The shared session-name rule takes the input string and returns the derived
  name or a clear refusal. It keeps the runtime's current derivation for every
  form the runtime accepts, and that derivation wins wherever the CLI's current
  parse derives a different name for the same input. The CLI calls the shared
  rule first and applies its existing fallback only when the rule refuses, so
  every CLI fallback result stays as it is today. For example, `host.io/tags/x`
  derives `host.io` in the runtime and `x` in the CLI today, and becomes
  `host.io` in both. The task lists every current CLI result that changes under
  this rule and pins each at its new value with the shared rule's reason.
- The shared guest-workdir rule owns the reserved top-level names and the check
  that a path is not the sandbox root, a reserved top-level directory or the
  agent home. It returns a decision with a named reason, so the runtime keeps
  its exact error wording and the CLI keeps its boolean. The runtime keeps its
  extra rules for empty or relative segments, the default workdir and home
  mappings; the CLI keeps its current result for every path it accepts or
  refuses today.
- Runtime callers keep their existing import paths. Names moved out of
  `rig-runtime-core` are re-exported at the old module path, and every existing
  public name and signature stays. No CLI flag, config key, HTTP response,
  persisted field or error message changes.
- Migration order: move the reserved-root decision first, switch the runtime
  refusal and the CLI predicate to it, then delete the CLI list and predicate;
  move the session-name rule into the shared library second, with the old
  runtime path re-exported; switch `rig run` last and delete its local mirror
  module. Each step compiles and passes the existing tests before the next.
- Risks to hold constant: no new dependency and no lockfile change; the
  runtime's refusal messages stay byte-for-byte; a path with an unnormalized
  segment keeps its current result on both sides; the CLI's default workdir
  stays `/home/agent/workdir` when the cwd is refused. The callers already
  disagree on `/home/agent/workdir`: the runtime accepts it as the default
  layout while the CLI refuses every path under `/home/agent`. Change neither
  answer here. The deliberate CLI name changes that follow from the runtime
  rule, such as `host.io/tags/x` becoming `host.io`, are pinned in the list
  above and nowhere else.

## Testing Decisions

- Session naming is observed through the existing unit tests in
  [`session_names.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_names.rs)
  and the CLI command tests in
  [`run.rs`](../../../rig-cli/src/cli/commands/run.rs). Add one table of forms
  both callers accept, covering a bare name, a tag, a registry path, a card URL
  and a digest, and assert the shared rule returns the runtime's name for each.
  The same table pins every current CLI result that changes where the CLI
  parser and the runtime derivation disagreed, with `host.io/tags/x` as the
  first entry, and the CLI tests for untouched fallback inputs stay as they
  are. Keep the runtime's error tests for invalid forms.
- Guest-workdir admission is observed through the CLI predicate tests and the
  runtime workdir refusal tests. Add a parity assertion over the shared
  reserved list and a case for a path under `/home/agent`, so adding a root to
  the list updates the shared rule without a second test edit. Pin the one
  path where the callers disagree, `/home/agent/workdir`, with the runtime
  accepting it and the CLI refusing it.
- Tests that need a working bubblewrap host keep their current skip behavior.
  The proof of the change is that the CLI's mirror module and duplicate
  reserved-root list are deleted, the parity table runs against the shared
  rule, runtime callers still compile with the old import paths, and every
  existing test name still runs.

## Out of Scope

- Changing the runtime's session-name derivation for any input, or which image
  references it accepts. The CLI's name changes only where it disagreed with
  that derivation today; those results are listed and pinned, not chosen one by
  one.
- Changing which workdir paths are allowed, adding or removing a reserved root,
  or changing the sandbox mount layout.
- Changing CLI flags, the session API, persisted fields, error wording or the
  default workdir name.
- Moving `bwrap`, the session namespace code, the session secret code or the
  rest of `run.rs` into another module or crate.
- Making the CLI depend on `rig-runtime-core`, or adding a new crate for names.

## Further Notes

- Evidence from the current tree: the CLI's local name module in
  [`run.rs`](../../../rig-cli/src/cli/commands/run.rs) says it mirrors the
  runtime and holds a tag-stripping fallback. The runtime and CLI derivations
  disagree on inputs the runtime accepts, such as `host.io/tags/x` (runtime
  `host.io`, CLI `x`). The CLI's reserved-root list has
  the same 14 strings as the runtime's list in
  [`bwrap.rs`](../../../runtime-rs/crates/rig-runtime-core/src/bwrap.rs), and
  the two checks are edited separately. Existing tests cover four CLI name
  examples, seven CLI path examples and three runtime name examples; none
  compares the copies.
- Rejected: a new `rig-runtime-names` package. The rules have no dependencies,
  no test command and no release cadence separate from `rig-core`, and the
  local module name in the CLI is not a package boundary.
- Rejected: making the CLI import the runtime crate. That crosses the product
  boundary that keeps the CLI an API client.
  [`session-isolation.md`](../../../docs/architecture/session-isolation.md)
  describes the runtime's workdir rules; the shared rule stops the CLI from
  guessing them.
