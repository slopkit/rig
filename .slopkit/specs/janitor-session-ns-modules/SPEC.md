---
mr_iid: 282
---
# Session namespaces live in modules by concern

## Problem Statement

The session namespace and identity rules live in one module,
[`session_ns.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_ns.rs),
at 2,488 lines: 1,965 production lines and a 522-line test module holding 14
tests. The file changed 15 times between 2026-10-20 and 2026-12-29, all 15
after 2026-11-20. Those changes cover uid allocation, descriptor-only ownership
walks, holder namespaces, the root sandbox helper, environment wiping, and
network namespace entry.

The module already marks three blocks with banners at lines 636, 965 and 1433,
but it still puts unrelated security rules in one file:

- Identity and uid allocation. The configured uid range, the checks against
  `/proc/self/{uid,gid}_map`, `/etc/passwd`, `/etc/group` and the data-dir
  owner, the persisted uid map, shared-workdir keying, mapped owners, and the
  host-workdir refusal.
- Ownership and traversal. The descriptor-only chown walk, its entry and time
  budget, `own_session_files` and `own_new_dir`, search permission down to a
  target, and the tests that race the walk.
- Holder and namespace lifetime. `NsRef` and `NetRef`, holder argv, holder
  spawning and liveness checks, the namespace map, stopping a namespace, and
  `wrap` and `wrap_net`.
- Helper entry and environment. `__rig-sandbox` dispatch, enabling the helper,
  process environment scrubbing, the hold loop, namespace reaping, and the
  parent checks.
- Entering a session namespace. `net-exec` parsing and execution, `enter`,
  namespace descriptor opening, inode and user-namespace validation, IPC
  joining, and dropping to the session user.

A change to uid range validation opens the same file as the descriptor chown
walk, the holder process lifecycle, and the root helper. The chown race tests
sit beside uid allocation tests and namespace argument tests. The module is
named in
[`session-isolation.md`](../../../docs/architecture/session-isolation.md) as one
of the central security boundaries, and a security review has to read all 1,965
production lines to check one rule.

The earlier route, ACP transport, session registry, publish and SSH server
splits left this as the largest security module with no internal boundary.

## Solution

The session namespace code is organized by concern under its existing module
path: identity and allocation, ownership and traversal, holder lifetime,
helper entry and environment, and namespace entry. A maintainer changing a uid
range or allocation rule opens one module and its tests. A maintainer changing
the descriptor ownership walk opens one module with the descriptor helpers and
the race tests. A maintainer changing holder setup or teardown opens one
module. A maintainer changing helper dispatch, environment wiping, or namespace
entry opens one module. Every public name, every permission and identity rule,
every namespace check, and all 14 test names stay as they are.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one mechanical split of one module with no behavior change, one
  crate and one reviewable diff.

## User Stories

1. As a maintainer changing uid range validation, allocation, or shared-workdir
   ownership, I want those rules and their tests in one module, so I can check
   the allocation invariant without reading descriptor chown code or namespace
   setup.
2. As a maintainer changing how session files are chowned or how search
   permission is granted, I want the descriptor walk, its budget and its race
   tests together, so the safety property has a local review boundary.
3. As a maintainer changing holder creation, lifetime, or wrapping, I want the
   holder and namespace lifetime code in one module, so a stop or restart
   change does not sit beside helper mode and environment scrubbing.
4. As a maintainer changing the root helper or namespace entry, I want helper
   dispatch, environment wiping and `net-exec` together, so the boundary
   between the runtime and a session process is visible in one place.
5. As an operator or session process, I want uid choice, file ownership,
   namespace isolation, network entry, environment clearing and all error
   messages to behave as they do today, so the split changes nothing I rely on.

## Implementation Decisions

- Split inside `rig-runtime-core` into peer modules under the existing
  `session_ns` module path. Module root keeps shared process state, shared
  namespace and identity types, and the public re-exports. The concerns are:
  identity and uid allocation; ownership and search traversal; holder lifetime
  and wrapping; helper entry and environment; namespace entry.
- The shared types `Identity`, `NsRef` and `NetRef`, and the process-wide
  helper and data-dir state, live in the module root or a small shared module
  so the concern modules do not depend on each other in a cycle. The
  crate-visible path of every name used outside this module stays
  `rig_runtime_core::session_ns::<name>`. Module root re-exports the moved
  public names and `open_beneath`; no new public name is added.
- Visibility widens only to `pub(super)` where a sibling module or a shared
  test module needs it. No item becomes `pub` to satisfy the split, and no
  module reaches into another concern's private fields.
- Tests move beside the concern they exercise, with their names, assertions and
  fixtures unchanged. The descriptor-only chown test helper stays private to
  the ownership module. Fixtures used by more than one concern become one
  crate-private test-support module only if the split needs it.
- Migration order: move namespace entry and its tests first; then ownership
  and traversal with its tests; then holder lifetime and wrapping; then helper
  entry and environment; leave identity allocation and module root last so
  every stage compiles and the full test set stays green between stages. No
  behavior change is mixed into a move.
- Risks to hold constant: uid allocation stays serialized by the uid-map lock
  and survives restarts; the ownership walk stays descriptor-based, never
  follows a link, keeps its 1,000,000 entry and 60 second budget, and keeps its
  marker rule; holder liveness still checks the recorded namespace inodes;
  helper mode still runs before any thread or runtime and still clears the
  process environment; `net-exec` still verifies the user namespace owner and
  drops to the session user; all error wording stays the same. A pure move diff
  is the check: moved lines change no logic, and the test list before and after
  matches.

## Testing Decisions

- Session namespace behavior is observed at the existing seams: unit tests in
  `rig-runtime-core` for uid range checks, allocation, chown traversal, helper
  argument parsing, environment scrubbing and namespace references, and the
  integration tests in
  [`session_namespace.rs`](../../../runtime-rs/crates/rig-runtime/tests/session_namespace.rs)
  that drive the built runtime helper and real session namespaces.
- Each concern keeps its tests: uid and allocation tests stay with identity,
  chown and traversal tests stay with ownership, holder argv and wrapping tests
  stay with holder lifetime, `net-exec` and namespace reference tests stay with
  namespace entry or the shared types they parse.
- Tests that depend on a working bubblewrap host keep their existing skip
  behavior. The proof of the split is structural as well as behavioral: the
  same 14 test names run before and after, the public `session_ns::` names are
  unchanged, and production code is moved rather than rewritten.

## Out of Scope

- Any change to uid allocation, uid range refusal, ownership, chown errors,
  search permissions, namespace setup, helper mode, environment scrubbing,
  `net-exec`, or error messages.
- New namespace features, configuration keys, helper arguments, or a second
  namespace model.
- Changing the sandbox helper invocation, `bwrap`, `session_net` firewall
  rules, or the session network model.
- Moving code to another crate, or changing any module outside `session_ns`
  and its tests.
- Splitting `bwrap`, `session_net`, `session_fs` or `beneath`, including their
  descriptor and mount helpers.
- Renaming tests, public functions, constants or wire arguments.

## Further Notes

- Evidence: `wc -l` reports 2,488 lines; the main test module starts at line
  1,966 and holds 14 tests. The file has three banner sections at lines 636,
  965 and 1433. `git log --oneline --since=2026-10-20 --
  runtime-rs/crates/rig-runtime-core/src/session_ns.rs` lists 15 commits, all
  after 2026-11-20, including `32bb359a` (unprivileged processes in one PID
  namespace per session), `c92f8e5b` (runtime environment, other sessions and
  host paths), `07f6856d` (per-session network, secrets and store),
  `9ecf6f52` (root pod sessions), `7e6e4cdf` (hosted T3 environment) and
  `ca1bb46b` (session view mounts).
- Rejected: a new crate. The module carries no separate dependency set or
  release cadence and every caller is in the same workspace; a module boundary
  is cheaper.
- Rejected: moving namespace holder behavior into `bwrap`. `bwrap` builds
  mount arguments and this module owns process identity, uid allocation,
  holder lifetime and namespace entry; merging them would join separate
  security boundaries.
- Survey baseline on this host: `rig-runtime-core` full suite passed 496 tests
  in the baseline run; a later full run had four bubblewrap tests fail with
  `bwrap: Can't bind mount /oldroot/etc/hosts` and the throwaway trigger
  handler test fail after the sandbox start failed. The same host failure is
  recorded from earlier runs on this machine and is unrelated to this spec.
