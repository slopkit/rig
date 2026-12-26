---
mr_iid: 224
---
# ACP transport lives in modules by concern

## Problem Statement

The runtime's ACP transport is one module,
[`acp_transport.rs`](../../../runtime-rs/crates/rig-runtime/src/acp_transport.rs),
at 3,427 lines: 1,903 production lines and 1,524 lines of 47 tests. It changed
twelve times between 2026-12-23 and 2026-12-25, across token breakdown over
ACP, final-update ordering, agent choice deduplication, hosted T3 sessions,
session lifecycle, and three root-isolation fixes.

One file holds four unrelated reasons to change:

- **Transport admission.** The authenticated HTTP and WebSocket entry, the
  per-token router cache with its bound and eviction, the WebSocket
  subprotocol negotiation, and the scope that a connection is bound to.
- **Protocol session operations.** Initialize, new, load, prompt, cancel, set
  config option, set model, list and close. They share one connection builder
  whose closures capture the same registry, token store and scope (roughly 480
  lines in one function), so a change to one operation is reviewed beside
  every other operation and its 25 capture clones.
- **Option shaping.** Model and session choices, the plan for changing a model
  mid-session, and the JSON shapes exposed to editors.
- **Notifications and turns.** Transcript replay, per-turn update ordering,
  turn barriers and cancellation, and the runtime-specific metadata attached
  to notifications.

A reviewer changing notification order opens the same file as a change to
token admission, and a test for model choices sits beside tests that build
routers and spawn agents. The runtime-route split
([`janitor-runtime-route-modules`](../janitor-runtime-route-modules/SPEC.md))
left the ACP transport out of scope because its route boundary is the already
separate ACP entry, not a group of handlers; that leaves this file as the last
large route-adjacent module with no internal boundary.

## Solution

The ACP transport is organized by side of the boundary it carries: admission
and routing, protocol session operations, option shaping, and
notifications/turns. A maintainer changing an editor-facing option opens only
the option module; a maintainer changing one session operation opens only the
protocol module; a reviewer checking notification ordering finds one owner for
it. The module's published surface and every wire response stay as they are.

## Delivery shape

- Size: small
- Shape: single-task
- Rationale: one mechanical split of one module with no behavior change and
  one reviewable diff; hours of work in one crate.

## User Stories

1. As a maintainer changing a model or session option over ACP, I want that
   shaping in its own module, so the diff and review do not open transport
   admission, turn barriers or every session operation.
2. As a maintainer changing one ACP session operation, I want that operation
   beside its sibling operations and tests, so I can see the shared input
   validation without reading notification translation.
3. As a reviewer of notification ordering or cancellation, I want the turn
   barriers and transcript replay in one module, so ordering rules have one
   owner.
4. As an editor or client, I want every ACP method, auth rule, response body
   and notification order to stay the same, so the split changes nothing I
   depend on.

## Implementation Decisions

- Split by concern inside `rig-runtime`, as peer modules under the existing
  `acp_transport` module path: transport/admission (HTTP POST and WebSocket
  upgrade, subprotocol selection, per-token router cache), protocol session
  operations, option shaping, and notifications/turns. The existing ACP module
  keeps its published items (`acp_router`, `acp_auth`, `HttpRouters`,
  `AcpScope`) at the same path so no caller outside this module moves.
- A connection context carries the shared handles (registry, token store,
  connection scope, live-session set, turn registry) into the operation
  modules, instead of each handler closure capturing its own clones. The
  context is crate-private and has no behavior of its own.
- Visibility is widened only as far as the move requires (`pub(super)` at
  most); no item becomes `pub` to satisfy a sibling module.
- Tests move beside the concern they exercise. Test names, fixtures and
  assertions stay unchanged; a fixture used by more than one concern moves to
  one crate-private test-support module rather than being copied.
- No behavior change: same paths, bearer/cookie/query credentials, WebSocket
  subprotocol echo, router cache bound and least-recently-used eviction,
  initialize/session/prompt responses, error details, notification ordering,
  and runtime metadata.

## Testing Decisions

- ACP behavior is observed at the same seam it is observed at today: the
  assembled ACP router and the agent built for one scope, driven with the
  in-memory test harnesses already in the module. No new integration harness
  is added.
- Each concern module owns the tests that fail when only its behavior changes:
  admission tests drive the router with credentials and upgrade headers,
  option tests read the returned choice JSON and planned change, and
  notification/turn tests drive the notification stream and barrier order.
- A boundary check is that no concern module imports another except through
  the shared connection context and the module's published types. A new edge
  back into admission from option shaping is the signal that the split drifted.

## Out of Scope

- The CLI-side ACP relay and the editor-facing transport in the CLI.
- The `agent-client-protocol` crate or any other dependency.
- New ACP methods, options, routes, capabilities or error text.
- The session registry, token store, session secrets, turn pipeline, SSH
  server, and hosted T3 modules beyond the calls the transport already makes.
- Splitting the protocol operations into one file per method, or renaming
  existing tests, handlers or published items.
- Performance work or router-cache policy changes.

## Further Notes

- Evidence: the file is 3,427 lines (`wc -l`), with the test module starting
  at line 1,904; `git log --oneline -12 -- runtime-rs/crates/rig-runtime/src/acp_transport.rs`
  lists the twelve changes since 2026-12-23. The previous route-module spec
  explicitly names "splitting the ACP transport" as out of scope, which is why
  it was not handled there.
- Rejected: a new crate. The transport has one consumer in the same binary, no
  separate dependency set or release cadence; a module boundary is the cheaper
  cut. Rejected: a file per ACP method. The operations share validation,
  registry calls and the connection context; folding them into one module keeps
  that context reviewable without adding a dozen cross-module imports.

## Acceptance Criteria

- No file outside the ACP transport module changes.
- Every existing ACP transport test keeps its name and assertions; only its
  module path and `use` lines change.
- Every ACP route path, credential rule, response body, error message,
  subprotocol selection and notification order is byte-identical.
- No new `pub` item appears outside the module's existing published surface.

## Proof

- `cargo fmt --all -- --check` and
  `cargo clippy --all-targets -- -D warnings` pass for `runtime-rs` in the
  project dev shell.
- `cargo test --manifest-path runtime-rs/Cargo.toml` runs the same ACP test
  names with the same assertions and the same results as before.
- `rg -n "acp_transport::" runtime-rs rig-cli` shows no caller change.
