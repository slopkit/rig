# Design: agents as ACP models in `rig acp`

**Status:** Draft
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
  "currentValue": null,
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

- How T3 shows a refused `set_config_option` (inline error or toast) and whether
  it reverts the picker.
- Whether T3 calls `session/new` for a real thread with the selected model
  already applied, or always sets it after `session/new`.
