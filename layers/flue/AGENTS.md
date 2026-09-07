# kit:layer:flue

This layer owns Flue: Node 26, `@flue/*` under `/lib/node_modules`, and
`/bin/flue-agent-server` — the warm session service that answers
`POST /v1/prompt` on `FLUE_LISTEN` (default `127.0.0.1:3583`). Agents that
stack this layer ship their role modules only; they must not vendor `@flue`.

`POST /v1/prompt` returns `{ ok, stopReason, output, code, updates }`.
`updates` are ACP session chunks mapped from Flue conversation-stream events
(`message-delta`, `tool-input`, `tool-output`, `tool-output-error`).

`FLUE_AGENT_MODULE` names the agent module to serve, `FLUE_DB_MODULE` an
optional persistence adapter module. Tool cwd stays `CI_PROJECT_DIR`
(`/home/agent/workdir`) — the service's own module root is under `/lib`.
