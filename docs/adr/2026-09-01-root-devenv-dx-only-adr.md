# ADR: Root devenv is monorepo DX only (no agent profiles)

**Status:** Accepted  
**Date:** 2026-09-01  
**Deciders:** SlopKit maintainers  
**Supersedes:** root `devenv.nix` `profiles` / `agentImports`, and CLI `kit devenv` / `kit up` / `kit build` (profile-activated host agent shells)  
**Related:** [`2026-08-31-kit-shell-session-root-design.md`](../superpowers/specs/2026-08-31-kit-shell-session-root-design.md), [`2026-08-30-flake-architecture-adr.md`](./2026-08-30-flake-architecture-adr.md)

## Context

Early kit used **devenv profiles** in the monorepo root `devenv.nix` as the host activation path for agent stacks: import `modules/agent` + every layer, enable a named composition, then `devenv --profile <name> shell` (wrapped as `kit devenv` / `kit up` / `kit build`).

That created a second composition surface next to agent flakes:

| Path | What it does |
|---|---|
| Agent flake + `rig build` / session root | Canonical Nix composition → materialize + store root |
| Root devenv `--profile` | Re-imports the same layers into the **host checkout** shell |

After the session-root design (`rig shell <session>` / attach inside the agent root), the profile path was leftover convenience. It also fought a hard requirement: **bare project devenv must not import agent layers** (otherwise monorepo DX picks up agent packages, banners, and secretspec pressure).

Keeping profiles only as opt-in modules still forced root `devenv.nix` to know every layer and agent, and kept CLI/docs teaching two ways to “enter” an agent env.

## Decision

**Root devenv is monorepo developer experience only.** It must not import `modules/agent`, `layers/*`, or `agents/*`, and must not define devenv `profiles` for agent compositions.

**Agent environments are session-scoped (and flake-composed), not host devenv profiles.**

### Normative rules

1. **`devenv.nix` (repo root)** may provide tools needed to work on rig itself (e.g. Bun, git, direnv, `rig` script). It must not enable or import agent layers.
2. **Composition** stays flake-native: `rig build <agent>` / `nix build .#agents-<agent>` (see flake ADR).
3. **Running / exploring an agent toolchain** uses a **session**: `sessions create` → `rig shell <session>` / `rig attach <session>` (session root from `lib.sessionRootAgent`).
4. **Removed CLI:** `kit devenv`, `kit up`, and the old profile-wrapper `kit build`. Do not reintroduce profile-based host activation without a new ADR. `rig build` is compose/materialize, not that wrapper.
5. **Optional** `layers/*/devenv.nix` files may remain as documentation / helpers for someone who imports those modules into a *custom* devenv; the **root** project devenv does not import them. Session roots still take binaries from first-class layer `packages`.

### Intended activation map

```
cd repo  →  direnv / devenv shell     →  monorepo DX (rig, bun, git)
rig build <agent>                    →  .agent / flake materialize
sessions create --agent <agent> …    →  session FS + store root
rig shell | attach <session>         →  agent tools on PATH inside root
```

## Alternatives considered

1. **Keep profiles, never import layers at root default** — what we had briefly: `agentImports` only under `profiles.*`. Still duplicates agent flakes in root devenv, keeps `kit devenv`, and invites drift. **Rejected.**
2. **Per-agent devenv in `agents/<name>/`** — possible later for host authoring without sessions; not required for v1; would be a separate decision. **Deferred / not chosen now.**
3. **Only session roots; no root devenv at all** — workable, but monorepo DX (direnv, Bun on PATH) is still useful. **Rejected** as “delete devenv entirely.”

## Consequences

**Positive**

- One mental model: flakes compose; sessions run.
- Bare `devenv shell` / direnv stay fast and free of agent packages and secretspec keyring demands for empty root secrets.
- Root `devenv.nix` stops being a catalog of every layer/agent.
- Aligns host DX with the session-root ADR (no parallel “fake agent env” on the checkout).

**Negative / costs**

- No one-liner host shell with layer packages without creating a session (or using ad-hoc Nix).
- MCP/`devenv up` on the host checkout is gone; MCP runs in-session.
- Older docs/scripts that say `kit devenv` / `--profile` are obsolete (historical plans under `.superpowers/` may still mention them).

## References

- Root [`devenv.nix`](../../devenv.nix), [`.envrc`](../../.envrc)
- [`AGENTS.md`](../../AGENTS.md) — session filesystem + Nix ownership
- [`2026-08-31-kit-shell-session-root-design.md`](../superpowers/specs/2026-08-31-kit-shell-session-root-design.md)
- [`2026-08-30-flake-architecture-adr.md`](./2026-08-30-flake-architecture-adr.md)
