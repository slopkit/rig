# ADR: `rig acp` offers the runner's agents as ACP models

**Status:** Accepted
**Date:** 2026-12-19
**Deciders:** SlopKit maintainers
**Supersedes:** alternative 5 and amends normative rule 7 of the [Editor ACP proxy ADR](./2026-10-31-editor-acp-proxy-adr.md)
**Related:** [T3 Code box ADR](./2026-12-19-t3-code-box-adr.md), spec: [agents as models](../superpowers/specs/2026-12-19-acp-agents-as-models-design.md)

## Context

`rig acp --agent <name>` pins one agent per proxy process. In T3 Code each Local
ACP command is its own provider instance, so N agents mean N wizard entries,
and a new agent on the runner appears nowhere until someone adds it.

The editor ACP proxy ADR rejected exposing agents as models because it
"overloads 'model' with 'agent'". The T3 box changes the weighting: the user
picks *what works on this thread*, and on a box that is the agent (its layers,
harness and sandbox) more than the LLM behind it. T3 builds its model picker
from the agent's ACP `configOptions` (a `model` select) or
`SessionModelState.availableModels`, and switches with
`session/set_config_option` or `session/set_model`.

## Decision

`rig acp` without `--agent` advertises the runner's agents as the values of the
ACP `model` config option. `--agent` keeps today's behaviour.

1. **Catalog.** The runner's `[acp] agents` list in its rig config, or every
   agent already built or pulled on the runner when the list is unset. Never
   agents that would need a pull on first use.
2. **Composite ids.** When an agent's harness reports its own models, each
   becomes `<agent> · <model>`; otherwise the value is the agent alone.
3. **Agent lock.** The agent is fixed once the session has run its first turn.
   A later switch to another agent is refused with a message that says to start
   a new thread. A switch between composite ids of the same agent changes only
   the inner model and is forwarded to the harness.
4. **Unbound sessions.** `session/new` without an agent creates a session that
   has no agent yet and starts nothing; selecting a model binds it. A prompt on
   an unbound session is an error that names the catalog.

## Normative rules

1. Rule 7 of the editor ACP proxy ADR now reads: a session must not fall back
   to a default agent. `session/new` may omit the agent; the first prompt may
   not.
2. Unbound sessions own no processes and no workdir, and the reaper removes
   them after a short timeout.
3. The proxy still creates nothing (ADR rule 2). Binding happens in the
   runtime.

## Alternatives considered

1. **Keep one provider per agent.** Works today with no code. Rejected as the
   default: clunky in T3, and new agents never appear.
2. **A separate `agent` config option** next to `model`. Keeps "model" honest.
   Rejected for now: T3's composer renders the model select prominently and
   other selects are not guaranteed to show.
3. **Allow switching agents mid-thread** by starting a new session in the same
   worktree, seeded with a transcript summary. Rejected: a different agent
   means a different home, harness and sandbox; that is a new thread, and T3's
   fork already covers it.

## Consequences

- One Rig provider per T3 server; agents appear as the runner gains them.
- The picker label "model" now means agent, and sometimes agent plus model.
- Probe sessions (T3 calls `session/new` to discover options) create unbound
  sessions that must be cheap and collected.
