# flue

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

## Shared database, scoped recovery

Sessions may share one `FLUE_DB_MODULE` database (Agency's Postgres), while
Flue's Node coordinator assumes it owns every row: each pass lists every
orphaned submission in the table. `src/submission-scope.mjs` wraps the adapter
so those listings return only rows of this server's agent **and** of an
instance id this process has served (`conversationId` of a request). Without
it, a server of another agent logs `agent_unavailable` for a dead session's
turn on every pass, and a server of the same agent replays another instance's
turn in its own workdir. An interrupted turn is recovered when its own session
is contacted again; the runtime's replay after a restart does that.

## Portable hooks

Materialize writes supported `layer.hooks` into `$HOME/harness.json`. The warm
service (`src/portable-hooks.mjs`) subscribes to the `@flue/runtime` observation
stream before `start()` and runs them with the OpenCode-shaped
`KIT_HOOK_META` (`hook`, `layer`, tool name, normalized args, exit code):

| Portable hook | Flue event |
|---|---|
| `session.start` | `agent_start` |
| `prompt.submit` | `submission_queued` |
| `session.idle` | `idle` |
| `tool.after` | terminal `tool` |

Because the built-in shell tool does not flag a non-zero exit as a tool error,
`tool.after` reads the exit code from `result.details.exitCode` rather than
`isError`. `tool.before` is **not supported**: the current Flue API has no
harness-level blocking pre-tool hook, so a blocking guard belongs in an
agent-module sandbox tool wrapper, not the harness. It is skipped, not faked.

