---
title: Runtime HTTP routes live in modules per authorization boundary and resource
status: "status::draft"
kind: task
spec: janitor-runtime-route-modules
source_mr_iid: 131
split_from_mr_iid: 131
---
# Runtime HTTP routes live in modules per authorization boundary and resource

**Outcome:** the runtime entry module keeps process startup, listeners, the shutdown budget, the reaper and router composition only. Each remaining route group lives in one module that owns its handlers, the middleware layer that guards them and the tests that drive them through the assembled router. Credential parsing, rejection responses, the body spool and the "administrative token or unbound token carrying this scope" check each have one definition. Every path, auth rule, CORS header, status code and response body the runtime serves stays byte-identical.
**Spec:** `.slopkit/specs/janitor-runtime-route-modules/SPEC.md`.

## Problem and evidence

`runtime-rs/crates/rig-runtime/src/main.rs` is 3,422 lines. Its router (`router`, l. 381) and route handlers run to l. 1595, and `#[cfg(test)] mod tests` starts at l. 1596. Thirteen commits between 2026-11-25 and 2026-12-15 touched it, one per feature that added or changed a route: transcript retention and reader tokens, runner device login and SSH, overlay export/import, closure push, image digests, ACP routes. A change to one route's auth rule lands in the same file as every unrelated route, so review has to find the changed rule among them.

Peer route modules already exist for pages (`web`), WebSocket (`ws`), webhooks, runner/device login, closure push (`store_push`) and ACP (`acp_transport`), each with its own router constructor. The session lifecycle routes, transcript read, token and ticket minting, token-scoped session data with its CORS layer, and overlay export/import stayed behind.

Two pieces of plumbing have already forked because no owner exists:

- The request-body spool (create a file under the registry's import spool, drain `BodyDataStream` chunks into it, remove it on error) appears in `import_session` (main.rs l. 1260) and in `store_push::import` (`store_push.rs` l. 98).
- The unbound-scope predicate `token.is_administrative() || (token.session_id.is_none() && token.allows(scope))` appears in `require_session_create` (main.rs l. 602) and `store_push::allowed` (`store_push.rs` l. 26).

## In scope

- The remaining routes leave the entry module, grouped by the authorization boundary the router already expresses: administrative session lifecycle routes and the transcript reader route, token and ticket minting, token-scoped session data and file routes with their per-session auth and CORS, overlay export/import, and the cross-cutting credential and middleware helpers. Health, well-known and router assembly stay with startup.
- Each group exposes one router constructor that mounts its routes together with the middleware layer that guards them, as the existing page, WebSocket, webhook, runner, store-push and ACP modules do. A route and its guard live in the same module.
- One owner for the body spool, called by both overlay import and closure image upload. It returns the I/O result; each caller keeps its current error shape (plain text for the overlay, JSON for the image upload).
- One owner for "administrative token, or an unbound token carrying this scope", used by session creation and closure push. Rejection response bodies and credential query keys keep their current single definitions.
- The route tests now in the entry module move beside the handlers they exercise, under the same test names with unchanged bodies and assertions, and still drive the assembled router through `tower::ServiceExt::oneshot`. Their shared state builder, request helpers and fixtures become one test-support module in the same crate.
- Handler visibility widens only as far as the move requires.

## Out of scope

- Any change to a route path, method, middleware order, auth rule, CORS header, status code, response body or error text.
- Renaming handlers, tests or existing route modules, and changing the page, webhook, WebSocket, ACP or closure-push modules beyond their call to the shared helper.
- `tower-http` or another middleware abstraction for CORS or uploads.
- Splitting the session registry, the ACP transport, the store or any runtime core crate.
- New features, flags, config keys or persisted fields, and any change to the Hunt end-to-end suite.

## Risks and unknowns

- **A route ends up outside its guard.** Moving a `route_layer` or `layer` call separately from the routes it wraps silently changes who may call them. The check is the assembled-router tests (`scope_matrix_against_routes`, `a_reader_token_opens_no_other_route`, `session_data_route_rejects_a_cross_session_token`, the upload and mint auth tests); a test that calls a handler directly would not catch it, so every moved route is exercised through the router. Fallback: move one group at a time with the full test suite green between.
- **The spool helper changes one caller's error shape.** The overlay import answers plain text and the image upload answers JSON for the same I/O failure. The check is the two callers' error branches after the move; where no existing test pins the body, compare the two responses before and after by inspection. Fallback: return a typed I/O error from the helper and let each caller build its existing response.
- **Visibility widens past the move.** Handler bodies pull in private helpers and state types, so a wrong module boundary forces `pub(crate)` or `pub` on items that were private. The check is the diff: no new `pub` in the crate and `pub(super)`/`pub(crate)` only where a moved item must be reached. Fallback: move the shared helper with the handlers that need it instead of widening.
- **A test is dropped or renamed in the shuffle.** The check is `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` before and after, compared by name, not by count.
- **Tests for other modules' routes live in the entry test module** (well-known, device login, SSH keys, prompt stream, homepage and HTML pages). They move to the module that owns the route they exercise; their names and bodies stay, so the function names match while the module path changes.

## Dependencies

None. The crate builds and tests on its own; sibling route modules are already merged.

## Approach

Split once along the authorization boundary, not by line count. Rejected: one file per handler, which adds cross-module imports without shrinking the blast radius, and keeping the tests in the entry module, which would force `pub(crate)` on every moved handler.

Each group is a module with one router constructor composed by `router`, mirroring `web::routes`, `acp_transport::acp_router` and `store_push`. The shared credential parsing, rejection responses, the spool and the unbound-scope predicate sit in a helper module in the same crate that every group calls; the helper returns the I/O result rather than a response so each caller keeps its bytes. Route composition order in `router` stays the same, since layer order can change routing and CORS behaviour.

The tests move beside their handlers; the test-support module keeps `test_state`, `seed_session`, the request builders and the fixtures so each group's test module can drive the assembled `router`.

## Acceptance criteria

- A maintainer changing one route group's behavior or authorization edits one module, and the diff contains no unrelated route, no entry-module handler and no second copy of auth or spooling logic.
- The entry module holds configuration, listener setup (TLS and Unix socket), the shutdown budget, the background reaper, health and well-known, and router composition; it holds no route handler body.
- Every path, method, auth rule, CORS header, status code and response body served by the assembled router is the same before and after the move, including the unauthorized rejection body and the overlay versus image-upload error shapes.
- Each route is guarded by a middleware declared in the same module that declares the route, and the guard's order relative to CORS and body limits is unchanged.
- Exactly one body-spool implementation and one unbound-scope predicate exist in the crate, and both callers use them.
- Every route test present before the move runs under the same test name with an unchanged body and passes.
- No item in the crate gains visibility wider than the move requires.

## Proof

- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` before and after, showing the same test names.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime` passes, and the CI `test` job (clippy `--all-targets -- -D warnings`, fmt check, both manifests) is green.
- A crate-wide search shows one spool loop and one unbound-scope predicate, both called from their two callers.
- The entry module holds no handler body and router composition still mounts every group in its prior order.

## Open decisions

None. The spec settled the grouping, the shared-helper ownership and the refusal to change behavior.
