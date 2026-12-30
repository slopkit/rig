# Flue as a session service

Date: 2026-09-07  
Status: accepted  
Related: [`2026-08-31-kit-shell-session-root-design.md`](./2026-08-31-kit-shell-session-root-design.md), [`2026-09-01-native-skills-harness-modules-design.md`](./2026-09-01-native-skills-harness-modules-design.md), [`2026-09-01-root-devenv-dx-only-adr.md`](../../adr/2026-09-01-root-devenv-dx-only-adr.md)

## Problem

Agency Flue agents fail in Rig sessions because `flue run` uses Vite with
**project root = process cwd** (the clone workdir). Agent packages live under
`/lib/node_modules`, workspace packages under `workdir/node_modules`. A
harness-runner that symlinks `$HOME/node_modules` → Flue/Agency paths is the
wrong seam: the runner must not know what Flue is, and agent vs workspace
Node trees must not share a resolve root.

## Goals

- Run Flue as a **warm session service** (create once, prompt many times).
- **`@flue` owned by the flue layer**, not agency.
- Agent Node packages under **`/lib/node_modules`**; workspace deps only under
  **`workdir/node_modules`**. No `$HOME` → `/lib` mapping.
- Harness-runner stays **harness-agnostic** (no Flue package paths).
- Generic path for **language runtimes / module trees** so other languages can
  follow the same pattern later.
- Root devenv remains **monorepo DX only** (existing ADR).

## Non-goals (this design)

- Host devenv `processes` / profiles that import agent layers.
- Making OpenCode/Claude into session services (unchanged one-shot/PTY model).
- Shipping a public Flue HTTP API outside the session bwrap network.
- Full devenv-eval for session roots in this change (optional follow-up).

## Decision summary

1. Generalize MCP spawn into **session services**.
2. Flue harness declares a long-lived Flue service whose app root is under
   `/lib`; prompts are delivered to that service, not via `flue run`.
3. Flue layer packages `@flue/*` (and the service binary/app). Agency ships
   role agent modules only.
4. Language modules declare toolchain + optional **agent** module trees into
   `/lib/...`; workspace installs stay in the workdir.

---

## Ownership

| Piece | Owner |
|--------|--------|
| `@flue/*`, Flue service app, Node for Flue | **flue layer** → `/lib/node_modules/@flue/…`, service on `PATH` / services manifest |
| Role agents, GitLab tools, agency secrets | **agency layer** (no nested `@flue`) |
| Workspace `package.json` / `node_modules` | **workdir only** |
| Start services + deliver work | **runtime** via generic `services.json` / harness metadata — no Flue names |

Agency agents **depend on** the flue layer in the stack. Publishing
`agency-*` images continues to compose flue + agency (+ git, unslop, …).

---

## Session services

### Today

`startSessionProcesses` reads `mcp.json` and detaches MCP servers inside
bwrap. Create/prompt runs `harness.json` `run` argv (`flue run … --message`).

### Target

Materialize a **`services.json`** (MCP can remain a special case or become
entries with `kind: "mcp"`):

```json
{
  "services": {
    "flue": {
      "command": ["flue-agent-server"],
      "env": {},
      "ready": { "tcp": "127.0.0.1:3583", "timeoutMs": 60000 },
      "work": {
        "kind": "http",
        "url": "http://127.0.0.1:3583/v1/prompt"
      }
    }
  }
}
```

Runtime on session create:

1. Prepare FS (home, workdir, root) as today.
2. Start all services; wait for `ready` probes.
3. If `work.prompt` is present, deliver via the harness’s **work** endpoint
   (FIFO queue per session, same as today’s `enqueueSessionWork`).

On prompt / ACP `session/prompt`: deliver to the same work endpoint; do **not**
spawn a new Flue process.

On session stop / wipe: kill the service process set (same as MCP PIDs today).

**Harness-runner** only: read harness/services metadata, spawn argv, HTTP/unix
POST for work, collect result. No `@flue` paths, no `NODE_PATH` hacks.

The OpenCode harness now emits its own `run`-mode `harness.json` and shells out
to `opencode run` — one OpenCode session per rig conversation id, see the
[Process tab trigger logs spec](./process-tab-trigger-logs/SPEC.md); Claude keeps
PTY attach until a later design. Flue is the first service-backed harness, and its
`harness.json` wins on a stack that carries both, because the harness modules are
applied `opencode` → `claude` → `flue`.

---

## Prompt protocol

**v1: HTTP inside the session network namespace** (loopback only).

Request (runtime → Flue service):

```http
POST /v1/prompt
Content-Type: application/json

{
  "conversationId": "<session id or caller id>",
  "prompt": "<prompt text>",
  "context": { },
  "idempotencyKey": "<runtime turn key>",
  "submissionId": "<attach to this submission>"
}
```

`prompt` is required unless the request carries `submissionId`. `context` is the session context object (the merged
`context.json`); the service passes it to Flue as `initialData`. `conversationId`
is the session context's `conversationId` when set, otherwise the session id.

`idempotencyKey` is optional and comes from the runtime: one key per turn, reused
verbatim when the runtime replays the turn after a restart. Flue admits the work
under that key, so a second POST with the same key attaches to the admitted
submission instead of admitting a duplicate. `submissionId` is the other half of
that: it attaches to a submission already admitted, and `prompt` is not required
on such a request.

The service answers with a `receipt` naming the submission:

```json
{ "submissionId": "sub_ik_<32 hex>", "uid": "<incarnation>" }
```

A submission admitted under an `idempotencyKey` gets a deterministic id: `sub_ik_`
plus 32 hex characters derived from the agent, the instance, and the key. That
prefix marks a caller-keyed admission, which is what lets a re-delivery adopt the
admitted submission instead of admitting a second one. Without a key the id is
server-minted as `sub_<ulid>`.

An `Accept: application/x-ndjson` request streams `{"receipt": …}` before awaiting
settlement, so the runtime can persist the receipt and re-attach if the connection
drops; the final record carries `receipt` too, as does a plain JSON response. Which line
is which is decided by the line's own keys (bda8d0f, see As built).

Response:

```json
{
  "ok": true,
  "stopReason": "end_turn",
  "output": "<assistant text or structured summary>",
  "code": 0,
  "updates": [],
  "receipt": { "submissionId": "sub_ik_<32 hex>" }
}
```

On failure: non-2xx or `{ ok: false, code, output }` → ACP/runtime maps to
`stopReason: "error"`, and the runtime settles the turn (it does not replay a
service that answered). A dropped connection or timeout reads as transient
instead, so the runtime keeps the pending turn and replays it with the same
`idempotencyKey`.

A work POST has two budgets, not one deadline over the body:

- `RIG_SERVICE_WORK_TIMEOUT_MS` (default 10 minutes) — how long the service may take to
  answer with response headers. The service writes them before it awaits settlement
  (`startNdjson` runs before `agent.dispatch`), so a turn that runs for an hour never
  spends this budget. The same setting stays the total budget of one ACP prompt.
- `RIG_SERVICE_WORK_IDLE_TIMEOUT_MS` (default 60 minutes) — how long the stream may stay
  silent between frames. An agent that keeps producing updates may stream for as long as it
  needs; silence means the service is stuck.

A stall or a broken connection settles the turn as `transient` and says which it was, with the
chunk count: `work POST to … stalled: no frame for 3600000ms after 12 chunk(s)` or `work POST to
… returned 200 and the stream broke after 3 chunk(s): error decoding response body`. Both keep the
pending turn for replay. Before this the runtime set one `ClientBuilder::timeout` over the whole
response body, so every turn longer than 10 minutes was cut mid-stream and reported as `work POST
returned an unreadable body` — a deadline dressed up as a malformed body. `WorkTimeouts` carries
the pair, and `a_streaming_turn_outlives_the_start_budget` pins it.

**Why not unix socket in v1:** HTTP is enough for loopback, easier readiness
probes and curl debugging inside `rig shell`. Socket can be added later as
`work.kind: "unix"`.

**Why not ACP directly into Flue:** ACP stays the runtime↔client bridge.
Flue speaks a small private work protocol so the runtime stays the only ACP
server.

Conversation durability: Flue service uses agency `db.ts` /
`FLUE_DATABASE_URL` (Postgres) as today; process restart mid-MR can continue
the same `conversationId` when the service comes back (best-effort; create
always starts the service before first prompt).

---

## Build shape (flue service app)

Flue’s supported long-lived shape is a **Vite + `@flue/vite` + Hono** app
(`vite build` / `vite preview` or node on the built entry)—not repeated
`flue run`.

### Flue layer

- Nix-install `@flue/cli`, `@flue/runtime`, `@flue/vite`, and peer tooling
  needed to run the service (`nodejs`, `vite`, `hono` as required) into
  `/lib/node_modules` (flat under `/lib`, owned by this layer).
- Ship a **`flue-agent-server`** (name TBD) derivation:
  - App root **fixed under `/lib/.../flue-agent`** (or similar), never the
    workdir.
  - Loads role agent module path from env (e.g. `FLUE_AGENT_MODULE`) or a
    small config file materialized by the flue harness.
  - Exposes `POST /v1/prompt` using Flue `start()` / assembled Node runtime
    (or the generated Hono entry—implementation choice in the plan; must keep
    Vite resolve root = app root under `/lib`).
  - Tool/sandbox cwd for the agent remains **`/home/agent/workdir`**
    (`CI_PROJECT_DIR` / Flue env cwd), independent of the app root.

### Flue harness module

Writes:

- `services.json` entry for the Flue service (command, ready, work URL).
- Optional thin `flue.config.ts` **inside the flue app root** (materialize
  into the layer package or generated under `/lib/...`), with `db` pointing at
  agency’s filesystem `db.ts` when agency is on the stack.
- Does **not** emit one-shot `harness.json` `run: ["flue","run",…]` for
  agency roles (or emits `harness.json` with `"mode": "service", "service":
  "flue"` for the runner).

### Agency layer

- Packages `@slopkit/agency` **without** bundling `@flue` (peer: flue layer
  present).
- Agents stay at `/lib/node_modules/@slopkit/agency/src/agents/<role>.ts`
  (or agency-owned path under `/lib`).
- Stack order: `… → flue → agency → …` so the service can import agency
  modules from `/lib`.

Revert any runtime `ensureHomeNodeModules` / agency-specific `NODE_PATH`
logic when this lands.

---

## Language modules (generic)

devenv’s `languages.*` shape is the UX analogue; session roots consume
**first-class layer options** that feed `packages` + `/lib` trees (root devenv
does not import agent layers).

### Node / JavaScript (v1 sketch)

```nix
agent.layers.flue = {
  languages.javascript = {
    enable = true;
    package = pkgs.nodejs_26;           # toolchain → session packages / PATH
    agentModules = [ flueNpm ];         # store tree → /lib/node_modules
    # workspaceInstall = false;         # never npm-install into workdir from the layer
  };
};
```

| Concern | Location |
|---------|----------|
| Runtime (`node`, `npm`) | session `packages` → `/bin` |
| Agent libraries (`@flue`, app) | `/lib/node_modules` (immutable, Nix) |
| Project / clone deps | `workdir/node_modules` only (human or agent `npm i` in the clone) |

Other languages later: same split (toolchain on PATH vs project env under
workdir; agent-scoped libs under `/lib/...` if needed).

Workspace and agent trees must not be merged into `$HOME/node_modules`.

---

## Runtime contract changes

| Surface | Change |
|---------|--------|
| Materialize | Emit `services.json` (+ optional harness `mode: service`) |
| Session create | Start services; ready probe; then optional first work |
| Prompt / ACP | HTTP work to service; keep FIFO |
| `harness.json` | Service mode for flue; keep `run` for other harnesses |
| Health / failure | If Flue service exits non-zero, mark session failed (or restart policy—plan chooses; v1 = log, and restart the service on the next work delivery when no session process is registered) |
| Version | Bump `runtime/package.json` when the runtime contract changes |

Relay / Agency webhook dispatch unchanged: still create/prompt named sessions.

---

## Alternatives rejected (for this design)

- **One-shot `flue run` + HOME→`/lib` links** — wrong seam; conflicts with workspace.
- **Standalone app but still one process per prompt (approach B)** — better than today, but user chose warm service (C).
- **Flue as host devenv process** — violates root-devenv DX-only ADR.
- **Putting agent `node_modules` on the Node walk from workdir via `$HOME`** —
  workspace fallthrough into agent packages.

---

## Implementation order (outline; plan comes after spec approval)

1. Revert Flue-specific harness-runner hacks; bump runtime.
2. Session services generalization (`services.json` + ready + work HTTP).
3. Flue layer: own `@flue` + `flue-agent-server` under `/lib`.
4. Flue harness: service metadata; stop emitting one-shot `flue run` for roles.
5. Agency layer: drop nested `@flue`; depend on flue layer packages.
6. Optional: `languages.javascript` options wiring into `packages` + agentModules.
7. Publish/redeploy; wipe stale sessions; verify kit-* notes on a test MR.

## Open points (resolved)

- Listen: layers emit `127.0.0.1:3583` via `FLUE_LISTEN` as a **template**. Bwrap
  does not unshare net, so concurrent sessions would collide on a fixed port —
  the runtime allocates a free loopback port per session, rewrites `FLUE_LISTEN`,
  `ready.tcp` and `work.url`, and starts the service; it writes the rebound
  `services.json` to the session home only once every service is listening, so a
  concurrent reader never resolves a port before something binds it (started
  processes are rolled back if that write fails). Host→loopback fetch still
  reaches it.
- Secrets: `services.json` cannot carry them (Nix builds it). The runtime merges
  `agencySessionSecrets(agent)` **under** `service.env`, so layer-declared
  `FLUE_*` and the bound listen address always win.
- The flue harness module only emits `harness.json` / `services.json` /
  `.flue/skills` when the agent stacks the flue layer. Materialize applies every
  harness module to every agent, so non-Flue agents (deepwriter, devops) must not
  inherit a service contract they cannot start.
- Server shape: Flue `start()` sidecar + Node HTTP (not Vite/Hono deploy) for v1.
- MCP stays on `mcp.json` in parallel with `services.json` (not merged this change).
- Crash between prompts: the next work delivery restarts MCP + services under
  the per-session runtime lock (nix `Backend::ensure_started`) and then sends the
  turn; a restart that fails is logged and the prompt fails. No watchdog.

---

## As built (bda8d0f)

The runtime picks the frame apart with `classify_ndjson_record`
([`harness_runner.rs`](../../../runtime-rs/crates/rig-runtime-core/src/harness_runner.rs)),
in this order:

- A non-null `update` is a streamed ACP update.
- A record carrying any of `ok`, `stopReason`, `output`, `code` is the settlement, even
  when it also carries `receipt`.
- A record with none of those keys and a numeric `costUsd` is the run's cost so far, saved
  on the pending turn and never recorded as an update (run cost limit, see the Flue
  paragraph in [layers](../../architecture/layers.md)).
- A record with none of those keys and a non-null `receipt` is the early receipt.
- `{"update": null}` and `{"receipt": null}` carry nothing and are ignored.

Anything else is the settlement as well.

Before bda8d0f the receipt test came first, so any line with a `receipt` key was stored as
the receipt and dropped. The service spreads its receipt into the settlement line
([`layers/flue/server/src/server.mjs`](../../../layers/flue/server/src/server.mjs)), so
every Flue turn lost its result: `final_record` stayed `Null`, the run read back
`ok: true` / `code: 0` with an empty output, and a turn that failed showed the `(empty)`
placeholder
([`acp.rs`](../../../runtime-rs/crates/rig-runtime-core/src/acp.rs)) instead of the
service's message, for example `[flue] The agent requires a model`.
`ndjson_classifies_result_with_receipt_as_the_result` pins the three frames.

The receipt the runtime persists on `pendingTurn` is unchanged: the settlement's own
`receipt` wins, and the early line is the fallback.

---

## As built (9e1c2e8)

The composed default model reaches a Flue agent as configuration. Before this commit the
Flue harness module ignored `models.default`, so an agent module had to hardcode
`useModel(...)`, and a composition without one failed `[flue] The agent requires a model`.

- [`modules/harness/flue.nix`](../../../modules/harness/flue.nix) writes `model` into
  `harness.json` when the composed `models.default` is set, next to `mode` and
  `privileged`. A composition with no default leaves the key out.
- [`portable-hooks.mjs`](../../../layers/flue/server/src/portable-hooks.mjs) gains
  `loadModel(home)`: it returns `harness.json` `model` when that value is a non-empty
  string, and `undefined` for a missing key, a missing file, or unparsable JSON.
- [`server.mjs`](../../../layers/flue/server/src/server.mjs) calls `loadModel()` before it
  imports the agent module, and sets `FLUE_MODEL` only when the environment has no
  `FLUE_MODEL` yet. A layer or session env value therefore wins over `models.default`.
- The `flue-service-env` check asserts `.model == "deepseek/deepseek-chat"` in the
  materialized `harness.json` (its test agent sets `flue.models.default`), and the
  `flue-agent-server` check greps `loadModel` out of the built `server.mjs`. `flue-hooks-unit`
  runs `portable-hooks.test.mjs`, which covers a set model, another key, and no file.

Agent modules still call `useModel(...)` once, because Flue requires that call. Only the
value is configuration-driven now.

---

## As built (806702d)

`models.default` alone was not enough. Pi keeps its own catalog per provider id, and that
catalog can name different model ids than the layer declares. Pi's DeepSeek catalog has
`deepseek-v4-flash` and `deepseek-v4-pro`, while [`layers/deepseek/default.nix`](../../../layers/deepseek/default.nix)
declares `deepseek-chat` and `deepseek-reasoner`, so `useModel("deepseek/deepseek-chat")`
failed with `Unknown model ID`.

- [`modules/harness/flue.nix`](../../../modules/harness/flue.nix) writes `harness.json`
  `providers` from the composed `models.providers` when that map is not empty, next to
  `model` and `hooks`.
- [`providers.mjs`](../../../layers/flue/server/src/providers.mjs) is new.
  `loadProviderConfigs(home)` reads the map out of that home's `harness.json` and returns
  `{}` for a missing file, unparsable JSON, or a `providers` value that is not an object.
  `registerProviders()` calls `deps.setProvider()` for each entry
  `providerFromConfig()` can build.
- `providerFromConfig()` handles `kind = "openai-compatible"` only, and returns
  `undefined` for any other kind or an empty model list. Auth comes from `apiKeyEnv`
  (`envApiKeyAuth("<name> API key", [ENV])`), the layer's `baseURL` is passed through, and
  `openAICompletionsApi()` supplies the streaming API. The build functions receive Pi's
  primitives as `deps`, so the unit test runs without `@earendil-works/pi-ai` installed.
- [`server.mjs`](../../../layers/flue/server/src/server.mjs) calls `registerProviders()`
  before `installPortableHooks()` and `start()`, so no agent prompt runs against an
  unregistered id.
- A provider is registered only when a composed layer declares one. An agent on a Pi
  built-in (agency, for example) is unaffected. Later compose entries win on the same id,
  and a registration overrides a built-in of that id.

A layer declares model ids and display names, nothing else. Pi normally reads reasoning
support, input modalities, cost, context window, and token limits from its catalog, so
these providers carry placeholders (`reasoning: false`, `input: ["text"]`, all costs `0`,
`contextWindow: 0`, `maxTokens: 0`). Requests still resolve and run.

Checks: `flue-service-env` asserts the `harness.json` `providers` for its test agent
(`.providers.deepseek.kind`, `.apiKeyEnv`, `.models["deepseek-chat"].name`),
`flue-agent-server` greps `registerProviders` in the built `server.mjs` and asserts
`providers.mjs` shipped, and the new `flue-providers-unit` check runs
`layers/flue/server/test/providers.test.mjs` under `node --test` (read the map, tolerate no
file, build a provider, skip other kinds and empty model lists).
