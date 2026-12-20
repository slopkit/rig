---
mr_iid: 158
---
# Session registry capabilities live in peer modules

## Problem Statement

[`sessions.rs`](../../../runtime-rs/crates/rig-runtime-core/src/sessions.rs) is
3,520 lines: 2,134 of code and 1,386 lines of 40 tests. One `impl
SessionRegistry` block holds 64 methods (49 public), with 18 free helpers
below it. They cover lookup and name resolution, session creation, agent
binding and rebinding, turn delivery, suspend/resume, stop/delete/archive/
recycle, the reaper, recovery on listen, drain and shutdown, and GC of orphaned
session directories, workdirs and store paths.

The file took 30 commits since 2026-10-20 and 21 since 2026-11-25. Each
feature added a capability beside the rest: unbound sessions and agent
binding, transcript retention and tombstones, recycling and renewal, JWT
secret bags, pending-turn replay on recovery, and GC of store paths referenced
only by pulled images. A change to the reaper opens the same file as a change
to create or to GC. The registry struct carries every capability's state in
one place (transcript retention, unbound TTL, stopped-archive window, the
harness model cache, the draining flag) beside the two per-session lock maps.

The crate has already split this type by capability:
[`session_overlay.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_overlay.rs)
and
[`session_secrets.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_secrets.rs)
each add an `impl SessionRegistry` block in their own file, and
[`session_turn.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_turn.rs)
and
[`session_services.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_services.rs)
own turn enqueueing and service startup. The remaining capabilities have no
such boundary.

Tests and code have also drifted apart. [`gc.rs`](../../../runtime-rs/crates/rig-runtime-core/src/gc.rs)
holds 12 tests that call the GC pass, while the pass and its disk helpers
(state preservation, contained removal, keep-path normalization, tree copy,
store closure resolution) sit in `sessions.rs`. Reading a GC test does not show
the code it exercises, and changing a disk helper edits a file whose subject is
the registry.

## Solution

The registry's capabilities sit in peer modules inside `rig-runtime-core`, one
per reason to change, in the shape the overlay and secret-bag blocks already
use. The registry keeps the struct, construction, configuration accessors,
lookup and the per-session locks. GC and disk hygiene move into `gc.rs` beside
the 12 tests already there; turn delivery moves into the existing
`session_turn.rs`; create and binding, and lifecycle and recovery, each get a
peer module that owns its methods and the tests that exercise them. A reviewer
changing the reaper or the GC pass opens one module with its tests beside it. Every public method keeps its name, signature
and module path, and callers still reach the same type.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one mechanical split of one module with no behavior change, one
  crate and one reviewable diff; splitting by capability group would put
  several tasks on the same file and shared test fixtures for no independent
  behavior to ship.

## User Stories

1. As a maintainer changing the reaper, archiving or recycling, I want that
   logic in its own module beside its tests, so the diff and review do not open
   session creation, turns and GC.
2. As a maintainer changing GC or a disk helper, I want the GC pass and its
   tests in the same module, so I can see what a test exercises without
   jumping to the registry.
3. As a maintainer adding a session capability, I want the registry's shared
   state and locks in one place and the overlay and secret-bag blocks as the
   pattern to follow, so the new code does not reopen a 3,500-line file.
4. As a caller of the registry (runtime routes, ACP transport, WebSocket
   handlers, SSH server), I want every public method to keep its name,
   signature and behavior, so the split changes nothing I call.

## Implementation Decisions

- The registry type keeps its fields, constructor, configuration accessors
  (transcript retention, unbound TTL, stopped-archive window, model cache,
  draining flag), lookup and name resolution, and the two per-session lock
  maps. The rest of its methods group by reason to change:
  - GC and disk hygiene: the GC pass with its injected closure resolver, the
    referenced-store keep set, state preservation on recycle, contained
    session-directory removal, protected-workdir detection, keep-path
    normalization, tree copying, store basenames, the image store references
    and the argv the store closure asks nix for.
  - Create and binding: session creation and its background task, unbound
    session creation, agent binding and rebinding, inner model selection,
    post-start bookkeeping, settling or failing a create, and the record-to-
    spec conversion used when a session starts over.
  - Turn delivery: the inline and queued turn paths, pending-turn replay,
    drain-aware enqueueing, and the settle step that writes the turn result
    and the live session status.
  - Lifecycle and recovery: suspend, resume, stop, retire, delete, archive,
    recycle, renewing a recycled session, the reaper pass, lifecycle policy
    reading, transcript retention cutoff, drain refusal and wait, shutdown, and
    recovery on listen.
- Each module uses the inherent-impl pattern `session_overlay.rs` and
  `session_secrets.rs` already use on the registry type. GC and disk hygiene
  join `gc.rs`; turn delivery joins `session_turn.rs`; create and binding get
  `session_create.rs`, and lifecycle and recovery get `session_lifecycle.rs`.
  No new type, trait or wrapper appears; no method is renamed or changes
  signature.
- Visibility is widened only as far as a move needs (a method another module
  now calls becomes `pub(crate)`). A move never changes a public module path:
  anything a caller outside the crate reaches through the registry module is
  re-exported there if it moves.
- The 40 registry tests move beside the methods they exercise with the same
  names, bodies and assertions. The shared builders (`registry()`,
  `running_session`, `session_spec`, `fake_registry`, `unbound`, `store`,
  `status`, `archived_record`) become one test-support module in the same
  crate, so each group's tests still build the same fixtures.
- The GC pass and its disk helpers move into `gc.rs`, so the 12 GC tests stay
  beside the pass they exercise.
- No behavior changes: no status transition, retention rule, lock order, log
  line, error text, HTTP status or persisted field changes.

## Testing Decisions

- The 40 tests in the registry module keep their names and assertions and move
  beside the code they cover; no test is rewritten to fit a module.
- The 12 tests in `gc.rs` keep their names, bodies and assertions where they
  are.
- The GC tests keep their injected closure seam so store closure resolution
  stays stubbed; nothing gains a real nix dependency.
- The shared fixture module is the one new seam. Tests still observe the
  registry's public methods and backend stubs, not another module's private
  helpers.
- The proof is the CI `test` job's commands: `cargo fmt --all -- --check`,
  `cargo clippy --all-targets -- -D warnings` and `cargo test` for
  `runtime-rs`, in the project dev shell, before and after.

## Out of Scope

- Splitting the ACP transport, the session store, the backend trait or any
  other crate.
- The runtime HTTP route split, which has its own task.
- Changing any public method's name, signature or behavior; changing any
  route, status, event, error text or persisted field.
- New abstractions beyond the peer modules: no traits, capability registries
  or dependency injection.
- Rewriting the record rebuild shared by create, recycle renewal and recovery.
  It moves with its group as it is today; a deduplication is a separate change
  with its own tests.

## Further Notes

- Evidence is the commit history since 2026-10-20 (30 commits, 21 since
  2026-11-25), the inherent-impl blocks already in `session_overlay.rs` (two)
  and `session_secrets.rs` (one), and the GC tests in `gc.rs` that exercise a
  pass living in `sessions.rs`.
- Rejected: extracting the registry into a new crate. It builds on the same
  store, backend trait, session types and secret-bag helpers as the rest of
  `rig-runtime-core`, so a crate boundary would add a manifest and edges
  without removing any coupling. The seam a maintainer cares about is the
  capability.
- Rejected: splitting by line count, one file per small helper group. The
  boundary is the reason to change; lookup and the lock maps stay with the
  struct because every group uses them.
- A sibling candidate exists for the ACP transport, whose request handling,
  token authorization, model choices and turn tracking share one module; it is
  not planned here.
