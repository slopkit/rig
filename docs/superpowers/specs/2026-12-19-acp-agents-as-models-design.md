# Design: agents as ACP models in `rig acp`

**Status:** Implemented (M1); see [Implementation notes](#implementation-notes)
**Date:** 2026-12-19
**Track:** M1 (independent of M2–M6; testable on a laptop with a local T3 and a local runtime)
**Related:** [ADR: agents as ACP models](../../adr/2026-12-19-agents-as-acp-models-adr.md), [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md), [editor ACP proxy design](./2026-10-31-editor-acp-proxy-design.md)

## Problem

`rig acp` requires `--agent` and advertises no models (`rig-cli/src/acp/relay.rs:110-138`).
The runtime rejects `session/new` without `_meta.rig.agent`
(`runtime-rs/crates/rig-runtime/src/acp_transport.rs:639-644`) and has no
`session/set_config_option` or `session/set_model` handler. In T3 a rig provider
therefore has an empty model picker, and every agent needs its own provider.

## How T3 uses models (facts this design relies on)

- The picker comes from a probe `session/new`: T3 reads the session's
  `configOptions` model select first, then `SessionModelState.availableModels`
  (`t3code packages/provider-acp-registry/src/server/probe.ts:236-287`).
- Live `config_option_update` notifications refresh the list
  (`provider-acp/src/server/AcpSessionRuntime.ts:1872,1999-2049`).
- Switching calls `session/set_config_option` when a model select exists,
  otherwise `session/set_model`; values not offered are refused unless they are
  custom models (`provider-acp/src/server/adapter.ts:10015-10040`).
- One ACP session per thread; resume uses `session/load` when advertised.

## Design

### Catalog

`rig acp` without `--agent` asks the runtime for the catalog with a new
`_rig/agents` request. The runtime answers from the runner config:

```toml
# ~/.config/rig/config.toml on the runner
[acp]
agents = ["wito-opencode", "deepwriter", "claude-code"]
```

Unset, the catalog is every agent built or pulled on the runner. An agent that
would need a pull is never listed.

### Model option

`session/new` without an agent returns a session with:

```json
{"configOptions": [{"id": "model", "category": "model", "type": "select",
  "currentValue": "",
  "options": [{"value": "wito-opencode", "name": "wito-opencode"},
              {"value": "wito-opencode · deepseek-v4", "name": "wito-opencode · deepseek-v4"}]}]}
```

Composite values `<agent> · <model>` exist only for agents whose harness
reports models. Getting those lists without starting every agent: the catalog
call reads them from the agent's materialized harness config when the harness
declares static models, and otherwise lists only the bare agent until a session
of that agent has run once, after which the runtime caches the harness's list
per agent digest.

Also advertise `SessionModelState` with the same values for clients that do not
read `configOptions`.

### Binding and the lock

| Request | Unbound session | Bound, no turn yet | Bound, after first turn |
|---|---|---|---|
| set model to agent A | bind to A, start A | rebind to A (restart processes) | refuse unless A is the bound agent |
| set model to `A · m` | bind to A, then forward `m` | same, forward `m` | forward `m` if A is bound, else refuse |
| `session/prompt` | error naming the catalog | run | run |

The refusal message: "This thread runs <A>. Start a new thread to use <B>."
Forwarding an inner model uses the harness's own `session/set_config_option` or
`session/set_model`.

`--agent <name>` keeps today's behaviour: the session is bound at
`session/new`, and the catalog is that one agent.

### Unbound sessions

An unbound session is a runtime record with no fs, no processes and no
workdir. The reaper deletes it after `RIG_UNBOUND_SESSION_TTL_MS` (default 10
minutes) unless it has been bound. T3's probe sessions end up here.

### Persistence

The bound agent and inner model are stored on the session record, so
`session/load` restores both and `configOptions` reports the current value.

## Changes

- `rig-cli/src/acp/relay.rs`: `--agent` optional; `initialize` unchanged
  (models come per session).
- `runtime-rs` `acp_transport.rs`: `session/new` without agent →
  unbound record; `session/set_config_option`, `session/set_model`; `_rig/agents`.
- Session store: `agent: Option<String>`, `inner_model: Option<String>`.
- Reaper: unbound TTL.
- `rig-cli/src/acp/editor.rs`: T3 wizard rows without `--agent`.
- Docs: AGENTS.md ACP section, editor ACP proxy spec pointer.

## Tests

- Runtime: unbound create, bind, rebind before first turn, lock after, inner
  model forward, prompt on unbound errors, unbound GC, load restores binding.
- `rig acp` against the `echo` harness: catalog from config, fallback to built
  agents.
- Manual: T3 local, Local ACP command `rig acp`, picker lists agents, a thread
  runs, switching agent mid-thread shows the refusal.

## To verify

Answered from T3 Code's source (`t3code` at `dfc0f8eb06`); the UI rendering
itself is not checked in a running T3.

- **How T3 shows a refused `set_config_option`, and whether it reverts the
  picker.** `configureSession` maps an `AcpRequestError` with code `-32602` from
  the model write to `AcpModelSelectionError`
  (`provider-acp/src/server/adapter.ts:9989-9992`), whose message is T3's own:
  *The agent did not accept the model "B". Choose another model for this
  provider, then retry.* (`adapter.ts:358-367`). `makeProviderFailure` shows that
  message as the turn's failure (`provider-core/src/server/failure.ts:138`), and
  the refusal leaves the session usable (`refusedWithSessionIntact`,
  `adapter.ts:378`). Rig's text ("This thread runs A. Start a new thread to use
  B.") stays on the error's `cause`, so it reaches T3's logs, not the user. Any
  other error code is shown as a generic provider failure, so the refusal uses
  `-32602`. The picker is not reverted: T3 records the selection only after the
  write succeeds, so the next send tries the same switch again and fails the
  same way until the user picks the thread's agent.
- **Whether T3 calls `session/new` with the model applied.** No. `session/new`
  carries `cwd`, `mcpServers` and `additionalDirectories` only
  (`AcpSessionRuntime.ts:2512-2524`). The model is applied afterwards by
  `configureSession` → `applyCatalogModel`: `session/set_config_option` on the
  model select, or `session/set_model` when there is no select
  (`adapter.ts:10008-10040`). `setConfigOption` skips the write when the
  option's `currentValue` already equals the pick, unless the driver sets
  `alwaysSetModel` (only Copilot does; `AcpSessionRuntime.ts:2290-2300`). So an
  unbound session must not report an agent as current, or picking that agent
  would never bind it. It reports `""`.

## Implementation notes

Decisions taken while implementing, where the design above was silent or did
not fit the code.

- **`currentValue` is `""`, not `null`.** The ACP schema types it as a required
  string, and a matching value would make T3 skip the write (see above). `""` is
  in no option, so T3 reports no current model, sends whatever its user picked,
  and its probe does not run model discovery (it only does when a model is
  current, `provider-acp-registry/src/server/probe.ts:442`). Without that, the
  probe would bind its session to each agent in turn and start every one.
- **`models` is raw JSON.** `agent-client-protocol-schema` 1.9.1 has no
  `SessionModelState`, `session/set_model` or a `models` field on the typed
  answers. The runtime handles `session/new`, `session/load`,
  `session/set_config_option`, `session/set_model` and `_rig/agents` with its
  own request types whose answer is JSON, and adds `configOptions` and `models`
  to the `session/new` and `session/load` answers.
- **`rig acp` does not call `_rig/agents`.** The catalog arrives with every
  `session/new` answer, so the relay forwards frames unchanged, as before.
  `_rig/agents` exists for clients that want the list without a session.
- **`[acp] agents` is listed verbatim.** A configured name may be a workspace
  agent that is built on first use, so the list is not filtered against the
  inventory. The "never needs a pull" rule holds for the fallback, which only
  lists the inventory.
- **No static harness models.** Reading models from each harness's
  materialized config would need a parser per harness (OpenCode, Flue, Claude),
  which [`AGENTS.md`](../../../AGENTS.md) rules out. Composite values appear once a
  session of the agent has connected to its harness. The list is cached per
  agent ref, not per digest: `$RIG_DATA_DIR/acp-models.json` keeps the last
  report and the digest it came from, and a session of a newer image replaces
  it. When a create settles, the runtime pushes a `config_option_update` so the
  picker gains the composites without another request.
- **Session record.** `agent` stays a `String`, empty while unbound, and a new
  status `unbound` marks the state; the rest is `acp: { selectable, innerModel,
  guestWorkdir }` on the record. `selectable` is false for a session created
  with an agent, which offers only that agent. Unbound sessions are hidden from
  `GET /v1/sessions`, the web list and `session/list`.
- **The lock.** A session has run a turn when its transcript has a stored update
  (the user's prompt is written when the turn starts) or a turn is running.
- **Rebind.** Stops the session, removes `$RIG_DATA_DIR/sessions/<id>` (home,
  per-session store, a cloned workdir) and creates the same id with the new
  agent and a name derived from it. A host or persistent workdir is not under
  that directory and is kept. The create holds the session's create lock, so a
  second pick waits for the first create to settle.
- **Inner models.** Forwarded with the harness's own method before it is
  recorded, so a model the harness refuses is not stored (and the client gets
  `-32602`). The stored inner model is re-applied after every create, resume and
  recovery. Picking the bare agent puts the harness back on the model it
  reported when it started. The harness's own `config_option_update`
  notifications update the known models and are not forwarded: the client's
  `model` option is rig's, not the harness's.
- **Restart during a bind.** A `creating` record without files (the restart cut
  the create short) is created again by recovery instead of staying `creating`.

## Not verified

- A manual run against T3: picker contents, a thread running, the refusal
  shown on a mid-thread switch.
- An end-to-end `rig acp` run against the `echo` harness on a real runtime. The
  runtime tests drive the ACP agent over an in-memory channel and the registry
  with a fake backend instead.
