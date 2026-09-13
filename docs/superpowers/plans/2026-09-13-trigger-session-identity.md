# Trigger Session Identity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Triggers declare a Mustache `session` name; Slack upserts one live session per workspace+channel.

**Architecture:** Nix copies optional `session` onto `triggers.json`. The runtime renders it, prefixes the agent leaf, then reuses a live NATO name from that canonical string or creates one. No vendor switch.

**Tech Stack:** Nix `evalKit` / materialize, Bun runtime, Mustache, bun:test.

**Spec:** `docs/superpowers/specs/2026-09-13-trigger-session-identity-design.md`

## Global Constraints

- Runtime stays vendor-blind (template is catalog data).
- Session names match `[A-Za-z0-9._-]+`.
- `?session=` pins; pinned dead is 409.
- Unpinned dead canonical → live NATO sibling or allocate.
- Bump `runtime/package.json` `version`.
- Slack template: `{{payload.team_id}}-{{payload.event.channel}}`.

---

### File map

- `modules/agent/trigger.nix` — `session` option
- `modules/agent/lib.nix` — export + same-kind conflict
- `modules/agent/materialize.nix` — `triggers.json`
- `modules/agent/flake.nix` — conflict check + catalog jq
- `layers/slack-mention-reactions/default.nix`, `agents/slack-agent/default.nix`, `agents/support/default.nix`
- `flake.nix` — slack-agent / support jq for `session`
- `runtime/src/session-names.ts` — `allocateFromBase`, `isNatoSibling`
- `runtime/src/triggers/{catalog,prompt}.ts`, `runtime/src/routes/webhooks.ts`
- Tests under `runtime/tests/`
- `runtime/package.json` version

### Task 1: Nix `session` option

**Files:** `modules/agent/trigger.nix`, `lib.nix`, `materialize.nix`, `flake.nix` (engine), Slack agent/layer nix, umbrella `flake.nix`

**Produces:** `triggers.json[].session` string or null; eval fails on disagreeing templates for the same provider+kind.

- [ ] Add `session` to `trigger.nix` (nullOr str, default null).
- [ ] `exportTrigger` inherits `session`. `collectTriggers` throws if two triggers share provider+kind with different non-empty `session` strings.
- [ ] `materialize.nix` `triggersJson` includes `session`.
- [ ] Engine check `triggers-session-conflict` via `tryEval`.
- [ ] Set Slack template on eyes + mention. Assert in slack-agent and support checks.

### Task 2: Runtime name + upsert

**Files:** `runtime/src/session-names.ts`, `runtime/src/triggers/prompt.ts`, `runtime/src/triggers/catalog.ts`, `runtime/src/routes/webhooks.ts`, webhook tests

**Produces:** `canonicalTriggerSessionName`, `resolveTriggerSession` per spec; webhook resolves when any matching trigger has `prompt` or `session`.

- [ ] `allocateFromBase(base, taken)`, `isNatoSibling(canonical, name)`.
- [ ] Render template → sanitize → prefix agent leaf.
- [ ] Unpinned: live exact, else newest live NATO sibling, else allocate from canonical.
- [ ] Pinned dead → 409.
- [ ] Handler-only with `session` creates a session; without still does not.
- [ ] Tests as in the spec (first/reuse/other channel/dead sibling/dead allocate/`?session=` 409).

### Task 3: Version

- [ ] Bump `runtime/package.json` `version` (0.4.10 → 0.4.11).
