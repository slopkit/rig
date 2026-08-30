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
openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout /tmp/kit-key.pem -out /tmp/kit-cert.pem -days 365 -subj /CN=localhost

export KIT_TLS_CERT=/tmp/kit-cert.pem
export KIT_TLS_KEY=/tmp/kit-key.pem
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

bun run kit -- sessions create --agent devops --name review-mr-42 --prompt "review"
bun run kit -- sessions list
bun run kit -- attach review-mr-42                    # interactive TTY
bun run kit -- attach review-mr-42 --script "uname -a"  # non-interactive
```

See root `AGENTS.md`.
