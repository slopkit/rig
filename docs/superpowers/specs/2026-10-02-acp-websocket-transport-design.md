# Design: ACP WebSocket transport

**Status:** Accepted
**Date:** 2026-10-02
**Related:** [OpenCode ACP session service](./2026-09-13-opencode-acp-session-service-design.md), [agent streaming protocols](../research/2026-08-30-agent-streaming-protocols.md), [Flue hooks and session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md), runtime [`AGENTS.md`](../../../AGENTS.md)

## Problem

The runtime is the ACP server editors talk to, but its transport is `POST /v1/sessions/:id/acp`: one JSON-RPC request per HTTP call, and `session/prompt` returns only after the turn completes, with updates drained into the response. There is no way for a client to receive `session/update` notifications live over the same channel.

The logs WebSocket (`/v1/sessions/:id/logs/ws`) streams, but its session frames are already mapped to rig's `LogFrame` shape (`text` / `kind` / `tool`). The raw ACP update is discarded, so an ACP client cannot get canonical `session/update` from it.

Roast (and the reusable chat component) need canonical ACP streaming. Rather than reconstruct ACP from mapped log frames, the runtime should expose a real ACP transport that pushes raw updates.

## Decision

Add a **bidirectional ACP WebSocket**: `GET /v1/sessions/:id/acp/ws`.

- Client → server: JSON-RPC requests and notifications (`initialize`, `session/new`, `session/load`, `session/prompt`, `session/cancel`, …), one JSON-RPC message per WebSocket message.
- Server → client: ACP `session/update` notifications pushed live as the agent works, plus JSON-RPC responses.
- Raw updates are the same objects the bridge already records; no mapping to `LogFrame`.

The HTTP `/v1/sessions/:id/acp` endpoint and the logs WebSocket are unchanged. `handleAcpRequest` already wraps the JSON-RPC server, so the WS is a thin transport adapter over it. The runtime keeps auto-answering `session/request_permission` internally (the backing agent's permissions are not forwarded to the editor in v1).

## Implementation

### Bridge subscription

`AcpBridge` (`runtime/src/acp.ts`) gains:

```ts
subscribe(sessionId: string, listener: (update: unknown) => void): () => void;
```

`pushUpdate` calls subscribers synchronously after recording the update, so every update path (`beginSessionTurn`, harness `onUpdate`, `completeSessionTurn`) is observed. A `sessionUpdateNotification(sessionId, update)` helper builds the ACP envelope:

```json
{ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "…", "update": { "sessionUpdate": "…" } } }
```

### Shared upgrade auth

`authorizeSessionUpgrade` moves to `runtime/src/handlers/session-upgrade-auth.ts` (token via bearer header, `?access_token=`/`?token=`, or cookie; session lookup). The logs WS handler uses the same helper; its old `authorizeLogsUpgrade` name is retired.

**Update (2026-10-08):** the Bun runtime these paths belong to is gone; the Rust
runtime serves `/v1/acp`. Its WebSocket handshake also accepts a session token from
`POST /v1/sessions/{id}/token` — `Sec-WebSocket-Protocol`, then
`rig.acp.first-message` + `initialize._meta.sessionToken`, then the `access_token` /
`token` query parameter — and binds the connection to exactly one session. Bearer and
cookie keep global scope. The `session/prompt` readiness guard moved into the core
registry as well: `run_turn_and_wait` waits out a `creating` create before it runs the
turn ([session persist](./2026-09-19-runtime-session-persist-design.md#create-in-flight)).
Details:
[Flue hooks and session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md).

### WS handler

`runtime/src/handlers/acp-ws.ts`:

- `onAcpOpen(ws, deps)`: resolve the session, subscribe to the bridge, send each update as a `session/update` notification. Returns the unsubscribe.
- `onAcpMessage(ws, deps, message)`: parse the JSON-RPC message; for `session/prompt`, apply the same readiness guards as `postAcp` (`whenReady`, `whenSettled`, running/idle); call `handleAcpRequest`; send the response when the request has an `id`. Notifications get no response. Malformed JSON gets a `-32700` parse error.
- Close: the route calls the returned unsubscribe.

### Route

`runtime/src/routes/acp-ws.ts` registers `.ws("/v1/sessions/:id/acp/ws")`, mirroring `logs-ws.ts` (auth in `beforeHandle`, per-socket unsubscribe in a `WeakMap`). Composed in `routes/index.ts`.

## Tests

- `tests/acp.test.ts`: bridge `subscribe` fires raw updates and stops after unsubscribe.
- `tests/acp-ws.test.ts`: `authorizeSessionUpgrade` accepts/rejects; `onAcpOpen` streams `session/update` notifications; `onAcpMessage` runs a stub `session/prompt` and returns a JSON-RPC result; unknown method returns `-32601`; malformed JSON returns `-32700`.

## Contract and versioning

New endpoint; new field on an internal type. Bump `runtime/package.json` `version` (and the root monorepo version) per [`AGENTS.md`](../../../AGENTS.md). No backward-compatibility shims.
