# Flue hooks and session tokens (rig)

- Date: 2026-10-08
- Status: ready-for-agent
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
