---
title: Runtime HTTP routes live in modules per authorization boundary and resource
status: "status::draft"
kind: task
spec: janitor-runtime-route-modules
source_mr_iid: 131
split_from_mr_iid: 131
mr_iid: 132
---
# Runtime HTTP routes live in modules per authorization boundary and resource

**Outcome:** the runtime entry module keeps process startup, listeners, the shutdown budget, the reaper and router composition only. Each remaining route group lives in one module that owns its handlers, the middleware layer that guards them and the tests that drive them through the assembled router. Credential parsing, rejection responses, the body spool and the "administrative token or unbound token carrying this scope" check each have one definition. Every path, auth rule, CORS header, status code and response body the runtime serves stays byte-identical.
**Spec:** `.slopkit/specs/janitor-runtime-route-modules/SPEC.md`.

## Problem and evidence

`runtime-rs/crates/rig-runtime/src/main.rs` is 3,422 lines: 1,595 lines of router and handlers, then its 42 tests from l. 1596. Thirteen commits between 2026-11-25 and 2026-12-15 touched it, one per feature that added or changed a route: transcript retention and reader tokens, runner device login and SSH, overlay export/import, closure push, image digests, ACP routes. A change to one route's auth rule lands in the same file as every unrelated route, so review has to find the changed rule among them.

Peer route modules already exist for pages (`web`), WebSocket (`ws`), webhooks, runner/device login, closure push (`store_push`) and ACP (`acp_transport`). `web::routes` and `acp_transport::acp_router` hand the entry point a router constructor; the other four expose handlers that `main.rs` still wires. The session lifecycle routes, transcript read, token and ticket minting, token-scoped session data with its CORS layer, and overlay export/import stayed behind in the entry module.

Two pieces of plumbing have already forked because no owner exists:

- The request-body spool (create a file under the registry's import spool, drain `BodyDataStream` chunks into it, remove it on error) appears in `import_session` and in `store_push::import`.
- The unbound-scope predicate `token.is_administrative() || (token.session_id.is_none() && token.allows(scope))` appears in `require_session_create` and `store_push::allowed`.

The router also carries two path couplings that a move can break quietly: the admin routes use relative paths and are nested under `/v1`, while the session data group carries full `/v1/sessions/...` paths at the root outside the bearer layer, and `session_data_auth` reads the session id by stripping the literal `/v1/sessions/` prefix from the request path.

## In scope

- The remaining routes leave the entry module, grouped by the authorization boundary the router already expresses: administrative session lifecycle routes and the transcript reader route, token and ticket minting, token-scoped session data and file routes with their per-session auth and CORS, overlay export/import, and the cross-cutting credential and middleware helpers. Health, well-known and router assembly stay with startup.
- Each group exposes one router constructor that mounts its routes together with the middleware layer that guards them, following the shape `web::routes` and `acp_transport::acp_router` already use. A route and its guard live in the same module. The peer modules without a constructor (`ws`, `webhooks`, `runner`, `store_push`) keep their handlers wired from the entry module and change only to call the shared helpers.
- One owner for the body spool, called by both overlay import and closure image upload. It returns the I/O result; each caller keeps its current error shape (plain text for the overlay, JSON for the image upload).
- One owner for "administrative token, or an unbound token carrying this scope", used by session creation and closure push. Rejection response bodies and credential query keys keep their current single definitions, and credential parsing (bearer header, token cookie, query keys) has one owner.
- The route tests now in the entry module move beside the handlers they exercise, under the same test names with unchanged bodies and assertions, and still drive the assembled router through `tower::ServiceExt::oneshot`. Their shared state builder, request helpers and fixtures become one test-support module in the same crate.

## Out of scope

- Any change to a route path, method, middleware order, auth rule, CORS header, status code, response body or error text.
- Renaming handlers, tests or existing route modules, and changing the page, webhook, WebSocket, ACP or closure-push modules beyond their call to the shared helper.
- Turning the `ws`, `webhooks`, `runner` or `store_push` modules into router constructors; their wiring stays where it is.
- `tower-http` or another middleware abstraction for CORS or uploads.
- Splitting the session registry, the ACP transport, the store or any runtime core crate.
- New features, flags, config keys or persisted fields, and any change to the Hunt end-to-end suite.

## Risks and unknowns

- **A route ends up outside its guard.** The auth middleware is the security boundary: the admin `require_bearer`, `require_session_create` on `POST /v1/sessions`, `require_transcript_read` on the transcript route, `session_data_auth` with its outer CORS layer on the session data routes, and the handler-level checks in closure push. Moving a `route_layer` or `layer` call separately from the routes it wraps silently changes who may call them. The check is the assembled-router tests (`scope_matrix_against_routes`, `a_reader_token_opens_no_other_route`, `a_reader_token_opens_no_surface_that_checks_its_own_credential`, `session_data_route_rejects_a_cross_session_token`, the positive scoped-create path in `a_connect_ticket_redeems_into_a_scoped_token_once`, `a_session_token_cannot_create_sessions_even_with_the_scope`, and the upload and mint auth tests); a test that calls a handler directly would not catch it, so every moved route is exercised through the router. Fallback: move one group at a time with the full test suite green between.
- **Path shape and merge position change a route.** Admin routes are relative and nested under `/v1`; the session data group carries full `/v1/sessions/...` paths and is merged at the root outside the bearer layer; ACP merges after `.with_state`. Axum panics when two merged routers carry the same method and path, and a dropped or doubled prefix answers 404. The check is that every test builds `router`, so an overlap fails all of them, and the scope matrix plus the context and file tests hit those prefixed paths. Fallback: keep each moved group's paths and merge site exactly where they are today.
- **The per-session guard depends on the literal path prefix.** `session_data_auth` takes the session id from `/v1/sessions/<id>`, so nesting the group under a prefix or changing its brace parameters makes the guard read the wrong id and refuse valid tokens. The check is `context_route_is_token_scoped_and_redacts_secrets`, `session_data_route_rejects_a_cross_session_token` and the files and git route tests. Fallback: leave that group's paths at the root shape.
- **The spool helper changes one caller's error shape.** The overlay import answers plain text and the image upload answers JSON for the same I/O failure. The check is the two callers' error branches after the move; where no existing test pins the body, compare the two responses before and after by inspection. Fallback: return a typed I/O error from the helper and let each caller build its existing response.
- **Visibility widens past the move.** Handler bodies pull in private helpers and state types, so a wrong module boundary forces `pub(crate)` or `pub` on items that were private. The check is the diff: no new `pub` in the crate and `pub(super)`/`pub(crate)` only where a moved item must be reached. Fallback: move the shared helper with the handlers that need it instead of widening.
- **A test is dropped or renamed in the shuffle.** The check is `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` before and after, compared by name, not by count.
- **Tests for other modules' routes live in the entry test module** (well-known, device login, SSH keys, prompt stream, homepage and HTML pages, the WebSocket handshake helper). They move to the module that owns the route they exercise; their names and bodies stay, so the function names match while the module path changes.

## Dependencies

None. The crate builds and tests on its own; sibling route modules are already merged.

## Approach

Split once along the authorization boundary, not by line count. Rejected: one file per handler, which adds cross-module imports without shrinking the blast radius, and keeping the tests in the entry module, which would force `pub(crate)` on every moved handler.

Each group is a module with one router constructor composed by `router`, following `web::routes` and `acp_transport::acp_router`. Paths and merge sites stay as they are today, so a group merged under `/v1` keeps relative paths and a group merged at the root keeps its full path; route and layer order in `router` stays the same, since layer order decides CORS and body-limit behaviour. The shared credential parsing, rejection responses, the spool and the unbound-scope predicate sit in a helper module in the same crate that every group calls; the spool helper returns the I/O result rather than a response so each caller keeps its bytes, and the scope helper returns the boolean decision the callers already compute.

The tests move beside their handlers. The test-support module keeps `test_state`, the session seeding and request builders, the reader token and frame fixtures, so each group's test module can build a request and drive the assembled `router`.

## Acceptance criteria

- Given a maintainer changing one route group's handler or authorization rule, when they make the change, the diff touches only that group's module, router composition and shared test support, with no unrelated route and no handler body in the entry module.
- Given the assembled router, when a client calls any existing route with a valid credential, the method, path, status, headers and body bytes are the same as before the move.
- Given a request to an administrative route, the transcript reader route, a session data route or a closure-push route, when the caller presents no credential, a transcript reader token, a session-bound token, a cross-session token or a token without the required scope, the response is the same rejection as before; and a connect-ticket token still creates a session while it opens no administrative route.
- Given a session data route called cross-origin, an `OPTIONS` preflight answers `204` with the allow headers before auth, and every response carries the same allow headers as before.
- Given an overlay upload and an image upload whose body stops mid-stream, each answers its own `400` body (plain text for the overlay, JSON for the image) and leaves no spool file behind; both spool through the single helper.
- Given an unbound token carrying `session:create` or `store:write`, or the administrative token, the authorization decision for session creation and closure push comes from the same single predicate; a session-bound token holding that scope is refused.
- Given the crate, one body-spool implementation and one unbound-scope predicate exist, each called by its two callers.
- Given the entry module, it holds startup, listeners, the shutdown budget, the reaper, health, well-known and router composition, and no route handler body.
- Given the pre-move test suite, every test runs after the move under the same name and passes, through the assembled router.
- Given the finished diff, no item in the crate gains visibility wider than the move requires.

## Proof

- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` before and after shows the same test names; the 42 tests from the entry module now belong to the modules that own their routes.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime` passes, and the CI `test` job is green (clippy `--all-targets -- -D warnings`, `fmt --check`, both manifests).
- A crate-wide search shows one spool loop, called by overlay import and image upload, and one unbound-scope predicate, called by session creation and closure push.
- The assembled-router tests named under risks cover the authorization boundaries: the scope matrix, the reader token against every other route, the cross-session token, the upload scope on `POST`, the scoped token creating a session, and the session-bound token refused.
- Before/after comparison of the two upload error responses settles the bytes where no existing test pins them.
- The entry module holds no handler body and still mounts every group in its prior position.

## Open decisions

None. The spec settled the grouping, the shared-helper ownership and the refusal to change behavior.
