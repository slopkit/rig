# runtime

Runtime and execution backends for SlopKit Rig agents (`firecracker`, `nix`, …).

- **Elysia** HTTPS API — sessions, attach WebSocket PTY, ACP JSON-RPC
- Does **not** live inside the `rig` CLI — `rig` is a client

### Source layout

```
runtime/src/
  server.ts           # entry: TLS listen
  app.ts              # createRuntimeApp()
  routes/             # Elysia route modules (HTTP/WS wiring)
  handlers/           # handlers called by routes
  sessions.ts         # session store
  acp.ts attach.ts auth.ts backends/
```

## Local run

```bash
# From monorepo root — preferred (background)
bun run rig -- runtime start
# Foreground: bun run rig -- runtime start --foreground

# Or generate certs + run runtime package directly
bun run scripts/gen-dev-certs.ts
export RIG_TLS_CERT=.rig/certs/dev.crt
export RIG_TLS_KEY=.rig/certs/dev.key
export RIG_RUNTIME_TOKEN=dev
export RIG_RUNTIME_PORT=7443
bun run runtime
```

## API (Bearer token)

| Method | Path | Notes |
|---|---|---|
| GET | `/healthz` | Unauthenticated |
| GET | `/` | Public session list (HTML) |
| GET | `/sessions/:name` | Session detail — Session / Process log tabs (HTML) |
| GET | `/v1/sessions/:id/logs/ws` | **WebSocket** live logs (cookie or `?access_token=` / Bearer) |
| POST | `/v1/sessions` | `{ name?, agent, backend?, work?, env? }` |
| GET | `/v1/sessions` | List |
| GET | `/v1/sessions/:id` | By id |
| GET | `/v1/sessions/by-name/:name` | By name |
| POST | `/v1/sessions/:id/suspend` | Suspend (`nix` → idle; `firecracker` stub → suspended) |
| POST | `/v1/sessions/:id/resume` | Resume |
| GET | `/v1/sessions/:id/attach` | Attach info (`live`, `websocketPath`) |
| GET | `/v1/sessions/:id/attach/ws` | **WebSocket** agent process stdio / logs |
| GET | `/v1/sessions/:id/shell` | Shell info (`live`, `websocketPath`) |
| GET | `/v1/sessions/:id/shell/ws` | **WebSocket PTY** bash in the session root |
| POST | `/v1/sessions/:id/acp` | ACP JSON-RPC (`initialize`, `session/new`, `session/prompt`, …) |

`env` is an optional `Record<string, string>` passed to the session's stdio MCP processes only (not services or the harness). Roast uses it to inject `ROAST_MCP_URL` and `ROAST_MCP_TOKEN`. Session env takes precedence over a same-named agent secret and over a same-named static `mcp.json` value.

## Session transcript

The Session tab on `GET /sessions/:name` is the reusable `<slopkit-chat>` element, loaded from `https://ui.slopkit.dev/chat/` (`elements.js` plus `transport.js`). It streams the session's canonical ACP `session/update` notifications over `GET /v1/sessions/:id/acp/ws?replay=1`. The `?replay=1` flag replays stored history on open before live updates; without it the socket only forwards updates from the moment it opens.

The element's composer is wired to `POST /sessions/:name/prompt` (`prompt=<text>`, form-encoded) on `prompt` events and `POST /sessions/:name/stop` on `stop` events.

`GET /transcript` remains a plain same-origin fallback, linked as **Plain transcript** next to the tabs, for clients that do not load the chat element.

## rig client

```bash
export RIG_RUNTIME_URL=https://127.0.0.1:7443
export RIG_RUNTIME_TOKEN=dev
export RIG_RUNTIME_INSECURE_TLS=1

bun run rig -- session create --agent devops --prompt "review"   # name: devops, then devops-alpha, …
bun run rig -- session list
bun run rig -- attach review-mr-42                    # agent process stdio / logs
bun run rig -- shell review-mr-42                     # interactive bash
bun run rig -- shell review-mr-42 --script "uname -a"  # non-interactive shell
```

See root `AGENTS.md`.
