---
title: ACP transport lives in modules by concern
status: "status::draft"
kind: task
spec: janitor-acp-transport-modules
mr_iid: 224
---
# ACP transport lives in modules by concern

**Outcome:** a change to ACP admission, one protocol session operation, editor-facing option shaping, or notification and turn ordering opens one module that owns that code and its tests. `acp_transport` keeps the items callers import (`acp_router`, `acp_auth`, `HttpRouters`, `AcpScope`) at the same path, and every credential, response and notification stays as it is today.
**Spec:** [SPEC.md](../../specs/janitor-acp-transport-modules/SPEC.md).

## Problem and evidence

`runtime-rs/crates/rig-runtime/src/acp_transport.rs` is 3,427 lines: 1,903 production lines, then 1,524 lines holding 35 tests from line 1,904. Twelve commits between 2026-12-23 and 2026-12-25 touched it (token breakdown over ACP, final-update ordering, agent choice deduplication, hosted T3 sessions, session lifecycle, three root-isolation fixes).

Four unrelated changes share the file:

- Admission: the `/v1/acp` router, auth middleware, WebSocket subprotocol negotiation, scope resolution from bearer, cookie, query, subprotocol token and first message, and the per-token HTTP router cache.
- Protocol session operations: the `build_agent` connection builder spans lines 585 to 1070. It opens with 30 cloned handles (registry, token store, scope, live sessions, turn registry) and registers ten request handlers, so a change to one operation sits beside every other operation's captures.
- Option shaping: model and session choices, the current-value lookup, and the plan and application of a model change.
- Notifications and turns: transcript replay, relay barriers, the turn registry, cancellation, runtime metadata and the prompt turn runner.

The route split ([`janitor-runtime-route-modules`](../janitor-runtime-route-modules/plan.md)) left ACP out because it already had its own module, so this is the last large route-adjacent module with no internal boundary. The test module shows the same mix: model-choice assertions sit beside router auth fixtures and the in-memory `Wire` connection harness.

## In scope

- Four concern modules under the ACP transport module: transport admission, protocol session operations, option shaping, and notifications and turns. Each owns its code and the tests that fail when only its behaviour changes.
- The published items stay reachable at the existing module path, so `main.rs` and every caller outside the module stay unchanged.
- A crate-private connection context carries the shared handles (registry, token store, the connection's shared scope handle, live-session set, turn registry) into the operation handlers, replacing the per-handler clone captures in the connection builder. The context holds no behaviour of its own; the reach check it exposes still delegates to `Token::reaches_session`.
- Existing tests move beside their concern with unchanged names, fixtures and assertions. Fixtures used by more than one concern live once in a crate-private test-support module behind `#[cfg(test)]`.
- The per-token router cache gets characterization tests for its bound, its least-recently-used eviction and its forget-on-invalid-token step, none of which a test pins today.

## Out of scope

- Any change to an ACP method, response body, error code or message, notification order, credential location, subprotocol echo or router-cache policy.
- Any file outside the ACP transport module, including the CLI ACP relay and the editor-facing transport in the CLI.
- One file per ACP method, a new crate, or a rename of existing tests, handlers or published items.
- Widening any item to `pub` or `pub(crate)` to satisfy a module boundary.

## Risks and unknowns

- **An authorization check lands on its own side of the split.** The reach rule is the security boundary: exactly one check decides whether a token reaches a session, through `Token::reaches_session`. Splitting admission from the handlers invites a second predicate or a handler that loses its guard. The check is the router and scope tests: `subprotocol_token_binds_one_session`, `query_token_is_the_fallback`, `first_message_marker_starts_unbound`, `expired_tokens_and_missing_scope_are_rejected`, `check_scope_allows_own_session_only`, `a_session_bound_bearer_reaches_its_session_on_an_upgrade_only`, `a_jwt_editor_sees_and_binds_only_its_agents`, `an_editor_opens_an_unbound_session_and_cannot_prompt_it` and `a_jwt_drives_acp_over_http_under_the_websocket_rules`. The check also reads the diff: one reach helper, calling `Token::reaches_session`, used by every handler. Fallback: keep credential parsing, scope derivation and the session guard in one module and import it, rather than dividing a rule across modules.
- **The connection scope is copied instead of shared.** A first-message connection starts unbound and binds on `initialize`; a caller connection and a cached HTTP router carry their scope into every later request. A context that stores the scope by value, rather than the shared handle the builder threads today, makes `initialize`'s binding invisible to later handlers. The check is `first_message_marker_starts_unbound`, `an_editor_opens_an_unbound_session_and_cannot_prompt_it`, `a_jwt_editor_sees_and_binds_only_its_agents` and `a_jwt_drives_acp_over_http_under_the_websocket_rules`, which also asserts one router per token and refuses another token's connection id. Fallback: the context holds the same shared scope handle and cloning the context clones the handle.
- **The router cache moves without a test pinning it.** `HttpRouters::MAX` (256), eviction of the least recently used router and `forget` for a token that no longer validates exist only in the code and its doc comment. After the move nothing shows they were preserved. The check is two admission tests written before the move: one caches more than `MAX` token routers, touches one, inserts another and asserts the touched router survives while the oldest untouched is gone; one revokes a token and asserts its request is refused and its cached router is dropped. The existing `a_jwt_drives_acp_over_http_under_the_websocket_rules` keeps asserting one router per token. Fallback: write both tests inside the admission test module, which can reach the cache, and keep the `len()` accessor test-only as today.
- **Notification and turn ordering changes while moving.** A relayed turn must flush its last updates before its answer, a loaded session must replay one user chunk per prompt in order, and a cancel must reach its targeted queued turn. The check is `a_relayed_turns_last_updates_go_out_before_its_answer`, `load_replays_one_user_chunk_per_prompt_in_order`, `load_replays_the_same_sequence_from_the_store`, `a_reloaded_connection_streams_the_running_turn`, `turn_registry_cancels_only_the_targeted_turn` and `a_session_cancel_reaches_a_queued_turn`. Fallback: move the relay, barrier and turn registry as one unit with no rewrite of their ordering logic.
- **Shared fixtures get copied or production visibility widens.** `Wire`, `run_two_prompts`, the record builders, `catalog`, `models` and `values` serve tests in several concerns. Copying them creates seeds that drift; putting them in a production module makes them `pub(crate)` outside tests. The check is one definition per fixture under `#[cfg(test)]`, and a diff with no new `pub` item and nothing wider than `pub(super)` inside the module. Fallback: a fixture only one concern uses stays in that concern's test module.
- **A test is dropped or renamed in the shuffle.** The check is `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` before and after, compared by test function name. Module paths change; names must not.
- **An error response is reworded while the shared error helpers move.** Both admission and operations build errors with the same two constructors. The check is `invalid_params_names_the_problem_in_the_message`, `internal_error_names_the_problem_in_the_message` and the JSON-RPC error assertions in the session and prompt tests. Fallback: keep one owner for the error constructors and call it from both modules.

## Dependencies

None. The work is inside one crate and starts from this branch; the route split that preceded it has merged.

## Approach

Split by concern, not by line count or by method. Admission owns turning a presented credential into a scope, the auth middleware, the WebSocket upgrade and subprotocol echo, and the per-token HTTP router cache. Protocol operations own the connection builder and the ten request handlers. Option shaping owns the choices, the editor-facing JSON and the model-change plan and application. Notifications and turns own replay, relay, the turn registry, cancellation, runtime metadata and the prompt turn runner.

The connection context is the one seam the operation handlers share: it carries the registry, token store, shared scope handle, live-session set and turn registry by handle, and hands each operation what it needs without a fresh pre-cloned capture per handler. Every item the context and handlers exchange is `pub(super)` under the ACP transport module; nothing becomes `pub` or `pub(crate)`. The parent module keeps or re-exports the four published items at the existing path.

Tests move with the code they cover. The concern modules' tests import from a crate-private test-support module for fixtures shared across concerns; existing tests keep their names and bodies, and only their module path changes. The two characterization tests for the router cache land with the admission tests before the move, so the cache's behaviour is pinned while it moves.

Rejected: one file per ACP method, which scatters the shared validation and connection context across a dozen cross-module imports; a new crate, which buys nothing for one consumer in the same binary; leaving the tests in the parent module, which forces wider visibility on every moved handler.

## Acceptance criteria

- Given a maintainer changing one protocol session operation, the diff touches the protocol operations module and, when shared, the connection context, with no admission, option-shaping or notification code.
- Given a maintainer changing how a model or session option reaches an editor, the diff touches the option-shaping module and its tests only.
- Given a client calling any ACP method over bearer, cookie, query or WebSocket auth, the response status, JSON-RPC result, error code, message and data, and the notification sequence are the same as before the move.
- Given a WebSocket upgrade offering a session token by subprotocol, query or first message, the accepted subprotocol, session binding and scope behave as before; an expired token, a missing scope or a cross-session request is refused with the same response.
- Given more than 256 tokens served over HTTP, the per-token router cache retains the most recently used routers and drops the oldest; a revoked or expired token's router is forgotten and its request refused; a connection id from one token opens nothing for another token.
- Given a relayed turn, its last updates reach the client before its answer; a loaded session replays one user chunk per prompt in order; a cancel reaches the queued turn it names and no other.
- Given the pre-move test suite, all 35 tests run after the move under the same names and pass, and the new admission cache tests pass.
- Given the finished diff, `acp_router`, `acp_auth`, `HttpRouters` and `AcpScope` are reachable at the ACP transport module path as before, no file outside the module changed, and no item gained visibility wider than `pub(super)`.

## Proof

- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` before and after lists the same 35 test function names plus the new cache tests; module paths differ, counts alone do not settle it.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime` passes, with the ACP tests running from their concern modules.
- The CI `test` job is green: clippy `--all-targets -- -D warnings` and `cargo fmt --check`, so no visibility widening or unused import is waived.
- The admission tests named under risks drive the assembled router for credential parsing, subprotocol echo, scope refusal and cross-token connection isolation; `check_scope_allows_own_session_only` and the editor tests cover the handler guard.
- The two cache tests assert the bound, least-recently-used eviction and forget-on-revoked-token through `HttpRouters`.
- The replay, relay and cancel tests named under risks assert update-before-answer ordering and targeted cancellation against the in-memory channel and the live turn machinery.
- A diff-wide check shows `main.rs` and every other caller untouched, no new `pub` item in the crate, and one definition per shared test fixture behind `#[cfg(test)]`.

## Open decisions

None. The spec settled the four-way grouping, the connection context, the visibility rule and unchanged wire behaviour.
