# Design: trigger session identity

**Status:** Accepted
**Date:** 2026-09-13
**Related:** [layer webhook triggers](./2026-09-12-layer-triggers-design.md), root [`AGENTS.md`](../../../AGENTS.md)

Supersedes **Session upsert (prompt triggers)** in the layer-triggers design.

## Problem

A Slack mention upserts the session named after the agent image (`slack-agent`). Stop, a failed pull, or a second `session create` occupies that name. The next mention still looks up `slack-agent`. Eyes still fire (handlers do not need a harness). Process and Session tabs on the session you actually started stay empty.

Operators want one session per Slack workspace and channel, created when that channel first mentions the bot, reused while it is live, and replaced when it is dead — not one global session per agent image.

## Decision

1. Each trigger may declare an optional Mustache `session` string. Same render context as prompts: `payload`, `headers`, `query`, `body`.
2. The runtime is still vendor-blind. It renders the catalog string, sanitizes it, prefixes the agent leaf, and upserts that name.
3. Slack layers set `session = "{{payload.team_id}}-{{payload.event.channel}}"`. Threads stay on that session; `thread_ts` remains prompt data.
4. `?session=` still pins a name for debugging. Pinned terminal (`failed`/`recycled`) is 409.
5. A not-terminal session with the canonical name is reused (resumed if `idle`/`archived`/`stopped`). A terminal canonical name does not 409: the runtime takes a live NATO sibling (`…-alpha`, …) or creates one.

## Non-goals

- Pretty channel names on the homepage (ids are the identity).
- Per-thread sessions.
- Persisted identity labels separate from the session name.
- Slack (or any vendor) switches in the runtime.
- Website copy in this repo (`slopkit/rig-website`).

## Nix

`modules/agent/trigger.nix` gains:

```nix
session = lib.mkOption {
  type = lib.types.nullOr lib.types.str;
  default = null;
  description = "Mustache session name (payload/headers/query/body). Empty/null → agent image name.";
};
```

`materialize.nix` copies `session` onto each `triggers.json` entry (omit or `null` when unset).

`collectTriggers` fails eval when two collected triggers share `provider`+`kind` and set different non-empty `session` strings.

Slack:

```nix
# layers/slack-mention-reactions
triggers.eyes = {
  provider = "slack";
  kind = "app_mention";
  handler = ./eyes.ts;
  session = "{{payload.team_id}}-{{payload.event.channel}}";
};

# agents/slack-agent and agents/support
triggers.mention = {
  provider = "slack";
  kind = "app_mention";
  prompt = ./prompts/mention.md;
  session = "{{payload.team_id}}-{{payload.event.channel}}";
};
```

## Name

1. If `?session=` is non-empty, that string is the target and it is **pinned**.
2. Else take the `session` template from matching triggers (they already agree, or none is set). Render with Mustache. Missing paths are empty.
3. Strip characters outside `[A-Za-z0-9._-]`. If the result is empty, fall back to `imageNameBase(agent)` (today’s default).
4. Prefix `imageNameBase(agent) + "-"` unless the sanitized string already starts with that leaf plus `-`. Example: agent `slack-agent@latest`, template `T0ABC-C0XYZ` → `slack-agent-T0ABC-C0XYZ`.

## Upsert

Resolve **once** per POST, before handler fan-out, when any matching trigger has a `prompt` **or** a `session` template. Handler-only triggers with `session` therefore create the channel session so Process logs have a home. Triggers with neither still create no session.

Let `canonical` be the name from **Name**. Live = `running` | `idle` | `creating` | `suspended`. Parked = `stopped` | `suspended` | `archived` (the home survives and `resume` restarts its processes on it). Terminal = `failed` | `recycled` (nothing to wake). NATO siblings are names `allocateSessionName` would emit from `canonical` as the series base (`canonical`, `canonical-alpha`, …).

Unpinned:

1. Session named `canonical` that is not terminal → use it (wait if `creating`; resume `idle`/`suspended`/`stopped`/`archived`).
2. Else newest live NATO sibling of `canonical` → use it.
3. Else create: `canonical` if that name is free, otherwise the next free NATO name from that base. Workdir still comes from `?workdir*` or the backend default.

Pinned (`?session=`):

- Same not-terminal/create path on that exact name.
- Terminal exact name → 409, no create, no sibling hunt. Handler IO still tees onto that record when it exists.

Prompt delivery (when a matching trigger has `prompt`) is unchanged after the session is resolved: render the prompt file, `enqueueSessionWork`, ACP turn. A terminal pinned session does not enqueue.

`stopped` was moved out of the terminal set so a long-lived session (the operational
case: an operator session that idled out and stopped) keeps its harness transcript
when a later trigger wakes it, instead of being replaced by a fresh sibling.

## HTTP

`202 { ok: true, session?: name }` includes the upserted name whenever a session was resolved (handler-only with `session` included). `409` only for a pinned dead name.

## Tests

- Engine: `slack-agent` / `support` `triggers.json` entries for `eyes` and `mention` carry the Slack `session` string. Two triggers on the same kind with different `session` strings fail eval (`tryEval`).
- Runtime, unpinned template `{{payload.team_id}}-{{payload.event.channel}}`, agent `support`:
  - First mention creates `support-T1-C1`.
  - Second mention on the same ids reuses it.
  - Different channel creates `support-T1-C2`.
  - Dead `support-T1-C1` plus live `support-T1-C1-alpha` → 202 on alpha, eyes+enqueue on alpha.
  - Dead `support-T1-C1` and no live sibling → creates `support-T1-C1-alpha`.
  - `?session=dead` on a stopped session → 409.
- Handler-only with `session` creates the session and tees stdout. Handler-only without `session` still creates none.

## Version

Webhook session targeting changes. Bump `runtime/package.json` `version`.

## Out of scope

- Looking up Slack channel display names.
- Dropping `?session=` / `?workdir*`.
- Changing harness or ACP delivery.
- GitLab/GitHub templates in this change (they can set `session` the same way later).
