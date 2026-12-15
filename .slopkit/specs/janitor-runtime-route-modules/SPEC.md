---
mr_iid: 131
---
# Runtime HTTP routes live in modules per authorization boundary and resource

## Problem Statement

The runtime's HTTP API routes, middleware, credential parsing and their tests
live together in the binary entry module
[`main.rs`](../../../runtime-rs/crates/rig-runtime/src/main.rs). It is 3,422
lines: 1,595 before its 42 tests. It took 13 commits between 2026-11-25 and
2026-12-15, adding transcript retention and reader tokens, runner device login
and SSH, overlay export/import, closure push, image digests and ACP routes.

Every one of those changes reopened the same file as session lifecycle routes,
file routes, uploads, token minting and authentication. The other route concerns
— hosted pages, WebSocket endpoints, webhook ingress, runner/device login,
closure push and ACP transport — already have peer modules. The routes left in
the entry module do not, so adding or fixing one route touches unrelated routes
and makes review find the changed auth rule among them.

Two pieces of shared plumbing have already been copied because the file has no
internal boundary for them. Streaming a request body to the data volume is the
same async block in the overlay import handler and in the closure image upload
handler. "The administrative token, or an unbound token carrying this scope" is
written once for session creation and again in the closure push module. A
third copy is the obvious next outcome.

## Solution

The runtime HTTP surface is organized by authorization boundary and resource.
Each route group owns its handlers, the middleware layer that guards them, and
the tests for that group, and hands the entry point one router constructor. The
entry point keeps process startup and composes the routers. Shared credential
parsing, shared rejection responses and request-body spooling each have one
owner. A reviewer changing a route opens one route group; a maintainer adding a
route reuses the existing auth and upload plumbing instead of copying it.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one mechanical split of one module with no behavior change and one
  reviewable diff, hours of work in one crate.

## User Stories

1. As a maintainer changing one runtime HTTP route's behavior or authorization,
   I want that route group's handlers and router wiring in their own module, so
   the diff and review do not open every unrelated route.
2. As a maintainer adding a runtime route, I want credential parsing, rejection
   responses and request upload spooling to have one owner, so a new route
   cannot fork its own auth rule or copy the spool loop.
3. As a reviewer of a runtime route move, I want every existing route test to
   run under the same name and body through the assembled router, so the split
   is proved to keep the same paths, auth layers and responses.
4. As an operator or editor client, I want every route path, status code, auth
   rule and response body to stay byte-identical, so the split changes nothing
   I depend on.

## Implementation Decisions

- Group the remaining routes by authorization boundary and resource, following
  the boundary the router already expresses: administrator/global-bearer session
  lifecycle routes; token-scoped session data and file routes with their
  per-session auth and CORS; session overlay export/import; token and ticket
  minting; and cross-cutting credential and middleware helpers. Health,
  well-known and router assembly stay with process startup.
- Each route group exposes one router constructor that mounts its routes and
  their middleware together, as the existing page, WebSocket, webhook, runner,
  store-push and ACP route modules do. A route is guarded by the same layer in
  the same module that declares it.
- One owner for the request-body spool: the overlay import and the closure image
  upload call it. It returns the I/O result; each caller keeps its current error
  shape (plain text for the overlay, JSON for the image upload).
- One owner for "administrative token, or an unbound token carrying this scope",
  used by session creation and closure push. Rejection response bodies and
  credential query keys keep their current single definitions.
- Handler bodies, route paths, middleware order, status codes and response
  bytes do not change. Handler visibility is widened only as far as the move
  requires, and no handler is renamed.
- The entry point keeps configuration, listener setup (TLS and Unix socket),
  shutdown budget, background reaper and top-level router composition. No route
  handler body stays there.

## Testing Decisions

- The 42 route tests now in the entry module keep their names, bodies and
  assertions; they move beside the handlers they exercise.
- Their shared state builder and request helpers become one test-support module
  in the same crate, so each route group's tests still drive the assembled router
  through `tower::ServiceExt::oneshot`, the prior art already used there.
- A route is observed through the assembled router, not by calling a handler
  directly, because the middleware layer is the part a move can place wrongly.
  Existing page, WebSocket and store-push tests keep their seams.
- The Hunt end-to-end suite stays as it is; no new integration harness.

## Out of Scope

- Splitting the session registry, the ACP transport, the store or any runtime
  core crate.
- Changing any route path, auth rule, CORS header, status code, response body or
  error text.
- Adopting `tower-http` or another middleware abstraction for CORS or uploads;
  the hand-written handlers stay as they are apart from moving.
- Renaming handlers, tests or existing route modules, or changing the page,
  webhook, WebSocket, ACP or closure-push modules beyond the call to the shared
  spool helper.
- New features, flags, config keys or persisted fields.

## Further Notes

- Evidence is the commit history of the entry module since 2026-11-25 (13
  commits, one per feature that added or changed a route) and the existing peer
  route modules; the two copies of body spooling and the two copies of the
  unbound-scope check are the concrete drift already visible.
- Rejected: fanning every handler into its own file. Most of these routes share
  one router, one auth layer and one set of rejection helpers; splitting to the
  smallest unit would add cross-module imports without reducing a change's
  blast radius. The boundary is the authorization group, not the line count.
- Rejected: keeping the tests in the entry module while handlers move. The tests
  reach private helpers and construct the same state; leaving them behind would
  widen handler visibility to `pub(crate)` across the crate and make every route
  move still edit the entry module.
