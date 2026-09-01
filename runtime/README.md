# runtime

Supervisor and execution backends for kit agents (`firecracker`, `nix`, …).

- **Elysia** HTTPS API — sessions, attach WebSocket PTY, ACP JSON-RPC
- Does **not** live inside the `kit` CLI — `kit` is a client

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
bun run kit -- runtime start
# Foreground: bun run kit -- runtime start --foreground

# Or generate certs + run runtime package directly
bun run scripts/gen-dev-certs.ts
export KIT_TLS_CERT=.kit/certs/dev.crt
export KIT_TLS_KEY=.kit/certs/dev.key
export KIT_RUNTIME_TOKEN=dev
export KIT_RUNTIME_PORT=7443
bun run runtime
```

## API (Bearer token)

| Method | Path | Notes |
|---|---|---|
| GET | `/healthz` | Unauthenticated |
| POST | `/v1/sessions` | `{ name?, agent, backend?, work? }` |
| GET | `/v1/sessions` | List |
| GET | `/v1/sessions/:id` | By id |
| GET | `/v1/sessions/by-name/:name` | By name |
| POST | `/v1/sessions/:id/suspend` | Suspend (`nix` → idle; `firecracker` stub → suspended) |
| POST | `/v1/sessions/:id/resume` | Resume |
| GET | `/v1/sessions/:id/attach` | Attach info (`live`, `websocketPath`) |
| GET | `/v1/sessions/:id/attach/ws` | **WebSocket PTY** (`?access_token=` or Bearer) |
| POST | `/v1/sessions/:id/acp` | ACP JSON-RPC (`initialize`, `session/new`, `session/prompt`, …) |

## kit client

```bash
export KIT_RUNTIME_URL=https://127.0.0.1:7443
export KIT_RUNTIME_TOKEN=dev
export KIT_RUNTIME_INSECURE_TLS=1

bun run kit -- sessions create --agent devops --prompt "review"   # name: devops, then devops-alpha, …
bun run kit -- sessions list
bun run kit -- attach review-mr-42                    # interactive TTY
bun run kit -- attach review-mr-42 --script "uname -a"  # non-interactive
```

See root `AGENTS.md`.
