# Flue hooks and session tokens (rig)

- Date: 2026-10-08
- Status: accepted (implemented in de97915, corrected in 8cd4945, e8384b9, 8614635, 7bdeab7)
- Sibling specs: gawk `2026-10-08-agent-mode`, roast `2026-10-08-direct-agent-sessions`
- Background: `gawk/docs/research/2026-10-08-browser-session-auth-patterns.md`

## Problem Statement

Two runtime capabilities are missing for an embedded agent chat.

1. The Flue harness ignores `layer.hooks` entirely, so a hook that should fire after a tool
   call never runs. An agent that pushes a repo cannot trigger a refresh through a
   portable hook.
2. A browser on another origin cannot authenticate to `/v1/acp`. There is no way to mint a
   short-lived, session-scoped credential, and the ACP WebSocket only accepts the global
   runtime bearer token or its cookie. A host page cannot hand a browser a credential that
   reaches exactly one session.

## Solution

Implement the portable hook contract for the Flue harness, and add **session tokens**: a
short-lived, session-scoped credential any caller holding the runtime credential can mint
and any transport can accept. The runtime transcript stays where it is; no proxy is added.

## User Stories

1. As an agent author, I want Flue to run my `tool.after` hooks, so that a portable hook works regardless of harness.
2. As an agent author, I want the hook to receive the tool name, the command arguments, and the exit code, so that a hook can react to a successful `git push`.
3. As an agent author, I want `session.start`, `session.idle`, and `prompt.submit` hooks to fire under Flue, so that portable hooks are consistent across harnesses.
4. As an agent author, I want unknown or unsupported hook ids handled predictably, so that a hook written for another harness does not crash the session.
5. As an agent author, I want the unsupported `tool.before` case documented, so that I know why a blocking hook does not run under Flue.
6. As a service, I want to mint a session token scoped to one session, so that a caller can hand a browser a credential that reaches nothing else.
7. As a service, I want the token to expire quickly, so that a leaked token has a bounded window.
8. As a service, I want the token to be reusable until it expires, so that a reconnect does not need a fresh mint round-trip.
9. As a browser client, I want to authenticate the ACP WebSocket with the token, so that I can connect without an Authorization header.
10. As a browser client, I want the token bound to one session, so that the chat cannot reach other sessions.
11. As a browser client, I want to open a WebSocket to `/v1/acp` from another origin, so that a host page can embed the chat.
12. As a runtime operator, I want the existing bearer/cookie auth to keep working, so that the built-in UI and CLI are unaffected.
13. As a runtime operator, I want an expired token rejected, so that stale credentials fail closed.
14. As a runtime operator, I want to revoke a session's tokens when the session ends, so that access does not outlive the session.
15. As a runtime operator, I want the built-in web UI's login shortcut to remain valid, so that nothing regresses.
16. As an auditor, I want the session token to be the only new browser credential, so that the global runtime token is not exposed.
17. As an auditor, I want the token to record its session id, scopes, and expiry, so that a connection can be checked against them.
18. As a maintainer, I want the hook implementation to mirror the existing OpenCode hook metadata shape, so that hook authors have one format.
19. As a maintainer, I want to reuse the existing short-lived-credential store rather than add a second one, so that there is one place to reason about expiry.
20. As a maintainer, I want the transport to reuse the existing WebSocket auth path, so that there is one credential-checking seam.
21. As a maintainer, I want tests for the hook stream and the token lifecycle, so that regressions are caught.

## Implementation Decisions

### Flue implements `layer.hooks`

- Serialize the collected portable hooks into the Flue `harness.json` (only supported ids;
  skip unknown ids the way the other harnesses do).
- The warm `flue-agent-server` subscribes to the runtime's observation stream and maps
  events to hooks. It does not register hooks from the service at module scope; it uses
  the process event subscriber.
- Supported: `tool.after`, `session.start`, `session.idle`, `prompt.submit`.
- Not supported: `tool.before` cannot block at the harness level with the current Flue API
  (a blocking pre-tool hook would require an agent-module sandbox tool wrapper). Document
  it as unsupported for Flue rather than silently ignoring it.
- Hook command metadata mirrors the existing OpenCode shape: `hook`, `layer`, and the tool
  name, normalized arguments, and exit code. Because Flue's built-in shell tool does not
  treat a non-zero exit as a tool error, success is determined from the exit code, not the
  error flag.

### Session tokens

- Name the concept **tokens**, not tickets. A token is a bearer capability with a validity
  window; it is reusable until it expires. Reserve "ticket" for a strictly one-time
  admission credential.
- Reuse the existing short-lived-credential store rather than adding a second one; rename
  it to a session-token store so its purpose is clear, and keep the built-in UI's one-time
  login redemption working.
- Mint endpoint: bearer-authenticated, takes a session id and returns an opaque token with
  a short expiry, scoped to that session. The token records `{ session_id, scopes, exp }`
  so a transport can validate it against the session being opened.
- Any transport can accept it; do not make it an ACP-only or web-UI-only thing.

### ACP WebSocket token auth

- Allow `/v1/acp` to authenticate a WebSocket handshake with a session token, in addition
  to the existing bearer and cookie credentials.
- Validate that the token's session id matches the session the connection targets, and that
  it has not expired.
- Prefer a transport that does not put the token in the URL: a WebSocket subprotocol or a
  first message. Accept the query string only as a fallback for clients that cannot send
  headers or subprotocols; a short TTL bounds the exposure.
- Do not change the HTTP/CORS behavior of `/v1/acp` in this work; the browser transport is
  the WebSocket, which is not subject to CORS preflight.

### Dependencies

- roast mints the token on the dashboard's behalf and hands it to the embed; gawk renders
  the embed. Both are consumers of the interfaces above.

## Testing Decisions

Good tests assert observable behavior: the JSON written into the agent image, the events a
subscriber produces, the HTTP token lifecycle, and the WebSocket authorization outcome.

- **Hook materialization**: extend the harness materialization tests to assert the
  supported hooks appear in the Flue `harness.json` and unknown ids are skipped.
- **Hook execution**: drive the `flue-agent-server` with a tool event whose command is a
  push and assert the `tool.after` command runs with the expected metadata, including a
  non-zero exit not firing as success.
- **Session tokens**: an HTTP test asserting mint requires bearer auth, returns a token
  scoped to the requested session, and that a token is rejected after expiry and after
  revocation.
- **ACP token auth**: a WebSocket test asserting a valid session token connects; that an
  expired token, a token for a different session, and a token with no session scope are
  rejected; and that the existing bearer/cookie path still works.
- **End-to-end**: extend `tests/e2e/in-container.sh` to cover token-authenticated ACP.

## Out of Scope

- Portable layer `tools`/`mcp` across harnesses. This is a separate item: today `tools`
  is OpenCode-only, `mcp` is stdio and unconsumed by any harness, and Flue's MCP support is
  remote-only.
- Injecting layer files or hooks into the runtime clone.
- OAuth resource-server validation of externally issued tokens (a later federation step).
- General CORS changes for `/v1/acp` HTTP.

## Further Notes

- The design deliberately avoids a proxy: because `acpChat` runs over a WebSocket, a
  session token is enough and the CORS/auth-ordering problems of the HTTP path do not
  apply.
- This is the dominant industry pattern: a trusted backend mints a short-lived,
  session-scoped credential and hands it to the browser, which presents it directly (see
  the background research document for OpenAI Realtime, Gemini Live, LiveKit, Ably, Pusher,
  and E2B).
- A blocking pre-tool hook is the one portable hook Flue cannot honor; if it is ever
  needed, it belongs in the agent module, not the harness.
- This work is independent of the other two tracks at the code level and only couples to
  them at integration.

## As built (de97915)

Verified against the tree rather than the design text where the two differ.

### Flue hooks

- [`modules/harness/flue.nix`](../../../modules/harness/flue.nix) filters the composed
  hooks to `tool.after`, `session.start`, `session.idle`, `prompt.submit` and writes
  `{ hook, layer, command }` entries into the agent root's `harness.json` under `hooks`.
  `tool.before` is dropped, and the module comment says why. Nothing is faked.
- [`layers/flue/server/src/portable-hooks.mjs`](../../../layers/flue/server/src/portable-hooks.mjs)
  installs one subscriber on the `@flue/runtime` observation stream and maps Flue events
  onto the ids: `agent_start` → `session.start`, `submission_queued` → `prompt.submit`,
  `idle` → `session.idle`, a terminal `tool` event → `tool.after`.
- `tool.after` metadata follows the OpenCode shape: `KIT_HOOK_META` carries `hook`,
  `layer`, `input.tool`, `output.args` (the tool call's normalized args, stashed at
  `tool_start`) and `output.exitCode`. The exit code comes from
  `result.details.exitCode`, because Flue's shell tool does not mark a non-zero exit as a
  tool error. The 64 KiB cap matches the OpenCode plugin: over it the payload loses
  `output` (`outputOmitted`), then everything but `hook` and `layer` (`metaOmitted`).
- A hook that fails to start or exits non-zero logs one line on the service stderr. It
  never fails the turn.

### Session tokens

- The store keeps its name from the design:
  [`SessionTokenStore`](../../../runtime-rs/crates/rig-runtime-core/src/web.rs) holds
  reusable session tokens and the one-time login tickets in one map, so expiry and
  revocation live in one place. A ticket is removed on redemption whether or not it had
  expired, and it is never valid as a session token.
- `POST /v1/sessions/{id}/token`, bearer-authenticated, returns `201` with
  `{ token, sessionId, scopes, expiresAt }`. The body is optional: `{ scopes, ttlMs }`.
  Defaults are scope `acp` and 5 minutes; `ttlMs` clamps to between 1 second and 1 hour. An
  unknown session is a 404.
- `POST /v1/login-tickets` still mints the one-time 15-minute ticket the CLI puts in a
  session link. Deprecated for removal as of `e8384b9` (see below).
- Tokens are revoked when a session stops or is deleted, and the lifecycle reaper drops
  the tokens of sessions it reaps. Login tickets survive all three.

### ACP token auth

- `/v1/acp` accepts a session token with the global bearer token and the
  `rig-runtime-token` cookie
  ([`rig-runtime/src/acp_transport.rs`](../../../runtime-rs/crates/rig-runtime/src/acp_transport.rs)).
  Three handshake channels, in the order the code checks them:
  - `Sec-WebSocket-Protocol: rig.acp.token.<token>` (preferred).
  - `rig.acp.first-message`, then `_meta.sessionToken` on the `initialize` request. Until
    that message arrives the connection may not make a session call.
  - The `access_token` or `token` query parameter, as the fallback for clients that cannot
    send a subprotocol.
- The token must carry the `acp` scope. When one wins, the handshake is served by a router
  whose agent is bound to that one session: it may `session/load` and prompt that session,
  and `session/new` or another session id is an error. An offered token that fails
  validation is treated as no credential at all.
- The `101` echoes the subprotocol it authenticated with. A standards-compliant client
  aborts a handshake whose response selects nothing it offered, so the subprotocol
  channels above need the echo to work in a browser (added in `7bdeab7`; see As built).
- Bearer and cookie keep global scope and unchanged behavior. The HTTP POST path on
  `/v1/acp` stays global-only, and CORS behavior did not change.
- As built in `de97915`, `/v1/acp` is the only transport that validated session tokens. The
  store is transport-agnostic, so another transport can accept the same token without a
  second credential store (two HTTP routes do; see
  [As built (3534d24)](#as-built-3534d24)).

### Docs still to update

[`AGENTS.md`](../../../AGENTS.md) is an agent instruction file, so this change did not
touch it. Two places there are now out of date:

- the hooks section (line ~357): the surface table needs a Flue row, with `tool.after` and
  the session events supported and `tool.before` not, plus the `KIT_HOOK_META` shape and
  the exit-code rule;
- the harness table (line ~313) says Flue generates only service files, and
  `Auth & transport` / `Sessions` do not mention `POST /v1/sessions/{id}/token` or
  session-token ACP auth. The Doc index there also has no entry for this spec.

## As built (8cd4945)

Follow-up on the Flue hook work above. These are corrections to when and how the hooks
fire, and to the ACP preflight gate; no new surface.

- The session hooks now match the portable payload contract that
  [`AGENTS.md`](../../../AGENTS.md) documents: `session.start` and `session.idle` carry
  `event` (the Flue observation) and `prompt.submit` carries `input`. `de97915` sent
  `{ hook, input: {} }` for all three. `tool.after` is unchanged.
- `session.start` fires once per `flue-agent-server` process. A second `agent_start`
  observation is ignored, because the warm service is one session.
- `prompt.submit` fires once per `submissionId`: Flue re-emits `submission_queued` on
  replay, and the subscriber drops the repeat. An observation with no `submissionId` is
  not de-duplicated.
- `flue-hooks-unit` in [`modules/agent/flake.nix`](../../../modules/agent/flake.nix) runs
  [`layers/flue/server/test/portable-hooks.test.mjs`](../../../layers/flue/server/test/portable-hooks.test.mjs)
  with `node --test`, so the event mapping and the payload assertions run under
  `bun run test:nix` (`nix flake check`) instead of only by hand.
- `/v1/acp` no longer special-cases `OPTIONS`. Every non-upgrade request, `OPTIONS`
  included, requires the global credential again, which is what `require_bearer` did
  before `de97915` and what "CORS behavior did not change" above means. The WebSocket
  session-token path is untouched.

## As built (e8384b9)

Refactor on top of the two sections above. Calls and payloads are unchanged; the cap now
lives in one file, and the login link is on its way out.

- The `KIT_HOOK_META` encoding moved into one shared file, at the time
  `layers/flue/server/src/hook-meta.mjs` and now
  [`modules/harness/hook-meta.mjs`](../../../modules/harness/hook-meta.mjs) (see
  8614635 below). The OpenCode layer materializes that file to
  `harness/opencode/hook-meta.mjs`, the generated plugin imports it, and the Flue
  service imports it from `portable-hooks.mjs`. The 64 KiB bound and the drop order
  (`output`, then `outputOmitted`, then `metaOmitted`) have one source of truth again
  rather than a copy per harness. `materialize-opencode` asserts the file exists, and
  `flue-hooks-unit` copies it next to the portable-hooks test so the import resolves
  under `nix flake check`.
- `POST /v1/login-tickets` is deprecated for removal, and so is
  `RuntimeClient.createLoginTicket`. The client method also changed shape: a failed mint
  throws `RuntimeHttpError` instead of returning `undefined`, and an empty token in a
  `201` throws rather than reading as "no ticket". Its only callers are `rig session
  create`, which prints the link as `?login=<ticket>`, and the hosted web UI, which
  redeems it into the `rig-runtime-token` cookie. Both are the follow-up work that
  retires the endpoint.
- `SessionTokenStore::mint_session_token` returns a `MintedSessionToken` (the opaque
  token plus the record it was stored under) instead of a `(String, SessionToken)`
  pair, and `AcpScope` gained `is_first_message`. Internal only, no wire change.
- [`tests/e2e/in-container.sh`](../../../tests/e2e/in-container.sh) now covers two
  session-token rejections that only the Rust unit tests asserted before: a token with
  no `acp` scope fails the WebSocket handshake with 401, and a token scoped to one
  session gets an in-band error when it calls `session/load` for another. The check
  script speaks enough of the protocol to send `initialize` then `session/load` and read
  the reply.

### Docs still to update

[`AGENTS.md`](../../../AGENTS.md) is an agent instruction file and this change did not
touch it. Its hook paragraph (line ~367) still describes the cap and drop order
correctly, but it does not say the encoding now comes from the shared Flue-layer module.
Its login-ticket note (line ~402) still presents `POST /v1/login-tickets` as the current
way to mint the link. Both need a human edit.

## As built (8614635)

Follow-up on the shared hook contract: the file moved out of a layer's sources, and the
`workspace-errors` check is green again. Hook ids, payloads, and token behavior are
unchanged.

- The shared encoder now lives at
  [`modules/harness/hook-meta.mjs`](../../../modules/harness/hook-meta.mjs), so no layer
  owns the contract. The Flue layer ships a copy in its own tree, the OpenCode layer
  materializes it to `harness/opencode/hook-meta.mjs`, and the file's own comment records
  that Claude reads its payload from stdin and does not use it.
- The Flue layer installs the service under `lib/layers/flue/server/src` and the module
  under `lib/modules/harness`
  ([`layers/flue/default.nix`](../../../layers/flue/default.nix)), so the
  `../../../../modules/harness/hook-meta.mjs` import in
  [`portable-hooks.mjs`](../../../layers/flue/server/src/portable-hooks.mjs) resolves to
  the same relative path in the checkout and in the built store. `lib/node_modules` stays
  where it was, so `@flue/*` still resolves through the normal Node walk, and
  `bin/flue-agent-server` execs `$out/lib/layers/flue/server/src/server.mjs`.
  [`layers/opencode/files.nix`](../../../layers/opencode/files.nix) reads the file from
  the new home.
- [`modules/agent/flake.nix`](../../../modules/agent/flake.nix) follows the layout:
  `flue-server` asserts the service, the hook subscriber, and the shared module at their
  new paths, and `flue-hooks-unit` copies the test and both sources into
  `layers/flue/server/src` and `modules/harness` before running `node --test`. The header
  of [`layers/flue/server/test/server.test.mjs`](../../../layers/flue/server/test/server.test.mjs)
  now shows `FLUE_AGENT_SERVER_SRC=$root/lib/layers/flue/server/src`.
- `withSource` in [`modules/agent/workspace.nix`](../../../modules/agent/workspace.nix)
  throws `layer must be a Nix module (got <type>)` for a value that is neither a function
  nor an attrset. The `workspace-errors` check passes `invalid = { layer = 1; }` and
  asserts `builtins.tryEval` reports failure; the `//` type error it hit before was not
  catchable, which kept `nix flake check` red.

### Docs still to update

This commit edited [`AGENTS.md`](../../../AGENTS.md) itself, so the Flue row in the hooks
table and the `harness.json` note in the harness table are current, and the pointer to
`modules/harness/hook-meta.mjs` is right. Still missing there, for a human edit: the Doc
index has no entry for this spec, `Sessions` and `Auth & transport` never mention
`POST /v1/sessions/{id}/token` or session-token ACP auth, and the login-ticket paragraph
(line ~403) still presents `POST /v1/login-tickets` as the way to mint the link.

## As built (7bdeab7)

The `/v1/acp` `101` now echoes the subprotocol the handshake authenticated with. The
server had accepted those sockets all along; the abort came from the client.

The endpoint read the token out of `Sec-WebSocket-Protocol: rig.acp.token.<token>` and the
`rig.acp.first-message` marker, then handed the request to the
`agent-client-protocol-http` upgrade handler, which negotiates no subprotocol and returns
a `101` without `Sec-WebSocket-Protocol`. A browser (and any standards-compliant client)
aborts a handshake whose response selects nothing it offered, so the dashboard chat closed
with 1006 even though the session existed and the token was valid. Only the
`?access_token=` fallback connected
([`rig-runtime/src/acp_transport.rs`](../../../rig-runtime/src/acp_transport.rs)).

- `negotiated_subprotocol(headers)` returns the first offered entry that is
  `rig.acp.token.<token>` or `rig.acp.first-message`, and `None` otherwise. An unrelated
  offer list (`chat, superchat`) selects nothing, as before.
- `select_subprotocol(response, protocol)` inserts that value only on a `101`. A `401`
  from a rejected handshake keeps no protocol header, so a failed upgrade stays a plain
  rejection.
- `acp_auth` captures the offer once, before it branches, and applies the helper on both
  acceptance paths: the global bearer/cookie path (`next.run`) and the scoped path
  (`router.oneshot`, which serves both a session token and the first-message marker).
  Non-upgrade requests, `OPTIONS` included, still pass through untouched.
- The echoed value is the offered protocol verbatim, so it carries the token string back
  in the response header. That is the subprotocol contract, not a new leak: the client
  sent that token, and it expires with the session token TTL.
- Rust unit tests cover the selection (`negotiated_subprotocol_selects_the_offered_protocol`,
  including the no-header and unrelated-offer cases) and the echo
  (`select_subprotocol_echoes_only_on_an_accepted_upgrade`, which asserts a `401` gains no
  header).
- [`tests/e2e/in-container.sh`](../../../tests/e2e/in-container.sh) gained a `proto` mode
  for its WebSocket probe: it parses `Sec-WebSocket-Protocol` out of the response headers
  and prints it next to the status. Two assertions then check that a session-token
  handshake echoes `rig.acp.token.<token>` and a first-message handshake echoes
  `rig.acp.first-message`. The credential-less `401` check is unchanged.

Unchanged: the token channels and their order, the `acp` scope requirement, the one-session
binding, the query fallback, and the global bearer/cookie scope. The HTTP POST path on
`/v1/acp` is not a handshake and is unaffected.

## As built (3534d24)

Session tokens grew two scopes, and the runtime exposes session data reads that accept them
over HTTP: three at `3534d24`, plus the file listing added in `4a82b87`.

### Token scopes

- `POST /v1/sessions/{id}/token` now defaults to `["acp", "context", "git"]` instead of
  `["acp"]`. An explicit `scopes` array still wins, the TTL rules are unchanged, and the
  store itself did not change. `mint_endpoints_require_bearer_auth` asserts the new default
  list.

### Token-scoped session data routes

`session_data_routes` in
[`main.rs`](../../../runtime-rs/crates/rig-runtime/src/main.rs) mounts four GET routes
outside the global bearer layer and authorizes each request in `session_data_auth`:

| Route | Returns |
|---|---|
| `GET /v1/sessions/{id}/context` | `sessionId`, `agent`, `backend`, `status`, `workdir`, `base`, `context` |
| `GET /v1/sessions/{id}/files` | `files[]` (tracked + untracked; `.gitignore` honoured in a repository), `truncated` |
| `GET /v1/sessions/{id}/git/status` | `branch`, `clean`, `entries[{status, path}]` |
| `GET /v1/sessions/{id}/git/diff?path=` | `base` (`HEAD`), `path`, `diff`, `untracked[]` |

- A request passes with the global bearer token or the `rig-runtime-token` cookie
  (`authorized`), or with a session token read from `Authorization: Bearer` or the
  `access_token` / `token` query. A session token must name the session in the path and
  carry `context`, `git`, or the `acp` scope; anything else is `401`. `context` and `git`
  are additive scopes, not a restriction: an `acp`-scoped chat token can read them.
- Authorization is per request, not per connection, so a leaked token reaches exactly one
  session's reads. `context_route_is_token_scoped_and_redacts_secrets` covers
  no credential, the global bearer, an unrelated scope, and a `context`-scoped token.
  `session_data_route_rejects_a_cross_session_token` covers a token minted for another
  session.
- An unknown session is `404`. `GET /context` answers `409` for a session with no
  filesystem, and the git routes answer `404` for it (`session_workdir` returns `None`).
  A git command that fails, for example a workdir that is not a repository, is a `500`
  whose body is the git error, stderr included.
- `GET /files` runs `git ls-files --cached --others --exclude-standard` in
  [`session_git.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_git.rs), sorts
  and de-duplicates the result, and falls back to a directory walk, skipping `.git`, when the
  workdir is not a repository. So `.gitignore` applies only in the git path. The list is
  clamped to `MAX_SESSION_PATHS` (20k), and `truncated` is `files.len() >= 20_000`, which
  means a tree of exactly 20k files also reads as truncated. A session with no filesystem is
  a `404` from `session_workdir`, like the git routes. The route is deliberately not part of
  `_rig/session_context`: the Files pane fetches it on demand, so a large tree never bloats
  the session load or the per-turn notifications.
- Tests for the file route: `files_route_lists_the_workdir` in `main.rs` (a tracked file is
  listed, no `.git/` path, and a file written after seeding appears on the next read),
  `workdir_files_lists_tracked_and_untracked_but_not_ignored` and
  `workdir_files_walks_a_non_repository` in `session_git.rs`. Nothing asserts `truncated` or
  the cap. The listing runs on `spawn_blocking`, like the git routes.
- CORS is deliberately permissive on these routes: `Access-Control-Allow-Origin: *`,
  methods `GET, POST, OPTIONS`, headers `authorization, content-type`, max age 86400, and
  `OPTIONS` answered `204` before auth. The direct-mode embed runs on another origin and
  sends the token in an `Authorization` header, so the preflight has to succeed without a
  credential. A wildcard origin cannot reach another tenant's data because every request
  still needs the per-session token. The rule above that `/v1/acp` CORS behavior does not
  change still holds for that endpoint.
- The runtime's own session page reads the same routes, same-origin with the cookie and no CORS.
  See [As built (3cb99fa)](./2026-10-02-rig-chat-transcript-design.md#as-built-3cb99fa).

### Context redaction

`read_session_context` reads `$HOME/context.json` as before. `redact_secrets` then replaces
the value of any key whose lowercase name contains `token`, `secret`, `password`, `passwd`,
`api_key`, `apikey`, or `private_key` with `[redacted]`, recursing through objects and
arrays and keeping the key so a client can still see which values were withheld. The
context route and `_rig/session_context` both serialize the redacted object, so no secret
value leaves the host through either path. Covered by
`redact_secrets_keeps_keys_and_recurses`, plus the route test asserting
`gitlabToken` reads `[redacted]`.

### Git reads

[`session_git.rs`](../../../runtime-rs/crates/rig-runtime-core/src/session_git.rs) is read
only: it never commits or writes. Every command runs `git -C <workdir>` with an explicit
argument list and no shell, so a session path cannot inject flags.

- `git_status` parses `status --porcelain=v1 --untracked-files=all`. A rename keeps the
  destination path, surrounding quotes are trimmed, and `branch` is `None` for a detached
  or unborn `HEAD`.
- `git_diff` is the working tree against `HEAD` (`--no-color`), falling back to the index
  diff when there is no commit yet, so the endpoint still answers in a fresh repository.
  The untracked list comes from `ls-files --others --exclude-standard`. `?path=` filters
  the diff and the untracked list; an empty or whitespace-only value is treated as absent.
- Tests: `parses_porcelain_codes_and_renames`, `status_and_diff_roundtrip_in_a_temp_repo`,
  and `git_routes_read_the_workdir` in `main.rs` (clean to dirty to untracked through the
  HTTP routes).

Both routes run the git work on `spawn_blocking`, so a slow repository does not hold the
async runtime.

### Docs still to update

[`AGENTS.md`](../../../AGENTS.md) is an agent instruction file, so this change did not
touch it. Its Sessions and Auth & transport paragraphs still describe only the mint
endpoint and the ACP handshake: they do not name `GET /v1/sessions/{id}/context`,
`/files`, `/git/status`, `/git/diff`, the `context` and `git` scopes, the wildcard CORS on those
routes, or context redaction.
