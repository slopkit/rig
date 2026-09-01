# AGENTS.md — hub (website)

Guidance for humans and coding agents working in **`hub/`**.

## Status

**Postponed.** Do not implement the hub app in the current foundation work.
This directory is a **scaffold** so the third product has a clear home in the monorepo.
When hub work resumes, start from the roadmap item and
[`docs/superpowers/specs/2026-08-30-hub-design.md`](../docs/superpowers/specs/2026-08-30-hub-design.md),
then write an implementation plan under `docs/superpowers/plans/`.

## Purpose

**Hub** is the human-facing **registry website** for SlopKit Rig: browse, search, and publish
agents and layers; show docs and install one-liners (`rig pull …`).

It is a **first-class product**, peer to:

| Sibling | Path | Role |
|---|---|---|
| **rig** | [`../rig/`](../rig/) | CLI — compose, pull/push, materialize, call runtime |
| **runtime** | [`../runtime/`](../runtime/) | Supervisor + backends — sessions, TLS API, ACP, attach |

Hub is **not** the CLI and **not** the supervisor.

## What hub does

- Catalog UX for layers and agents (name, description, tags, stack, refs).
- Search and detail pages with **install one-liners**.
- Publish entry points (CLI-first is fine initially; web publish later).
- Talk to **registry indexes / artifact metadata** (same conceptual catalog `rig` pulls from).

## What hub does not do

- Run agent sessions or attach to harness UIs (that is **runtime** + **`rig attach`**).
- Embed Firecracker, Nix builds, or the supervisor process.
- Live inside the `rig` binary or under `runtime/`.
- Replace the registry transport — hub is UX (+ optional index), not the only way to pull.

## Boundaries

```
authors ──rig push──► named registry ◄──rig pull── consumers
                         ▲
                         │ index / metadata (later)
                       hub (browse / search / install copy)
```

- Do not put hub UI under `rig/` or `runtime/`.
- Do not put supervisor or CLI logic under `hub/`.
- Shared Nix definitions stay in repo-root `modules/`, `layers/`, `agents/`.

## When implementing (later)

1. Confirm or revise the hub design spec.
2. Write `docs/superpowers/plans/…-hub-….md`.
3. Scaffold the real web app here (likely Next.js — see design doc).
4. Keep the rig registry client and hub catalog models aligned over time.

Until then: leave this tree minimal; prefer rig + runtime work.
