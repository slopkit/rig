# Design: `claude-code` and `codex` harness layers

**Status:** Draft
**Date:** 2026-12-19
**Track:** M2, as two independent tracks (Claude Code, Codex). File secrets come from M6; until then both read credentials from env.
**Related:** [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md), [token secret bags](./2026-12-19-token-secret-bags-design.md), [OpenCode ACP session service](./2026-09-13-opencode-acp-session-service-design.md)

## Problem

No layer ships the Claude Code CLI (`AGENTS.md`, "No layer ships the Claude
Code CLI yet"); `modules/harness/claude.nix` only writes settings, hooks and
skills. Codex is on the roadmap only. A box whose agents are Claude Code or
Codex needs both as ACP harnesses, the way `layers/opencode` runs a warm ACP
service.

## Shape (both layers)

- A warm session service with `work.kind = "acp"`, like `layers/opencode`.
- The ACP adapter and the CLI it drives, packaged with Nix and on the
  session PATH.
- Secrets declared in the layer's secretspec, never baked in.
- Models reported by the adapter feed composite ids in M1.
- A `tty` surface running the CLI itself, so `rig run <agent>` in a terminal
  opens the native TUI.

## Claude Code

- Adapter: Zed's Claude Agent SDK ACP adapter (`claude-code-acp`, TypeScript),
  pinned and built with Nix (bun or node from `layers/node`).
- CLI: `claude` from nixpkgs or the pinned npm package.
- Credentials: `CLAUDE_CODE_OAUTH_TOKEN` (from `claude setup-token`, a
  subscription) or `ANTHROPIC_API_KEY`; one of them required.
- Config: `modules/harness/claude.nix` keeps generating `.claude/settings.json`,
  hooks and skills; the layer only adds the runtime pieces.

## Codex

- Adapter: `codex-acp` (Rust), built with Nix.
- CLI: `codex`.
- Credentials: `~/.codex/auth.json` as a file secret (`CODEX_AUTH`), or
  `OPENAI_API_KEY`. Until M6 lands file secrets, a service wrapper writes
  `CODEX_AUTH` from env to `~/.codex/auth.json` with mode 0600.
- Config: a `modules/harness/codex.nix` for skills and `AGENTS.md`, added when
  needed; not required for the first version.

## Agents

Add `agents/claude-code` and `agents/codex`, each composing the harness layer
plus the common development layers, so a box has something to list.

## Tests

- `nix flake check` builds both layers and agents.
- A runtime test starts each service with a fake credential and checks the ACP
  `initialize` handshake (no network call).
- Manual: a real turn with real credentials, before announcing the layers.

## To verify

- The adapter accepts `CLAUDE_CODE_OAUTH_TOKEN` the way the CLI does.
- `codex-acp` reads `~/.codex/auth.json` and refreshes it in place (the file
  must stay writable in the session home).
- Both adapters advertise `loadSession` so `session/load` resumes the harness
  conversation.
