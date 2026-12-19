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

As built (`layers/claude-code`, M2a):

- The adapter was renamed: `@zed-industries/claude-code-acp` is deprecated in
  favour of `@agentclientprotocol/claude-agent-acp`
  (github.com/agentclientprotocol/claude-agent-acp). The layer takes
  `claude-agent-acp` 0.70.0 and `claude-code` 2.1.245 from the flake's pinned
  nixpkgs, so a `flake.lock` bump moves both. npm had 0.118.1 and 2.1.353 on
  2026-12-19. nixpkgs wraps the adapter with `CLAUDE_CODE_EXECUTABLE` set to
  its `claude`, so the service and the terminal run one CLI; the layer drops
  the SDK's own bundled native CLI (about 300 MB) from the adapter.
- `claude-code` is unfree. The layer re-imports nixpkgs with an
  `allowUnfreePredicate` that admits only `claude-code`; consumers set nothing.
- SecretSpec has no "one of": both secrets are optional, and
  `harness/claude/acp.sh` exits with a message naming both when neither is set
  (a login the terminal saved in `~/.claude/.credentials.json` also counts).
- `services.claude` speaks ACP on stdio and has no `ready` probe. The service
  id is `service:claude`, which joins the secret-guard privileged list: the
  adapter is Node, but the `claude` it spawns is a Bun binary with a static
  BoringSSL and inherits the adapter's env.
- `tty` runs `claude`. Claude Code cannot attach to a running process, so once
  the ACP conversation has a transcript the terminal opens it with
  `claude --resume <id> --fork-session`; the fork keeps two processes from
  writing one transcript.
- `agents/claude-code` composes `secret-guard`, `shell`, `git`, `claude-code`,
  `node`, `python`, `rust`, `go`, `forge`, `unix-tools`, `build-tools`. Not
  `git-ssh`: its required key would block a box agent that works in a T3
  worktree.

## Codex

- Adapter: `codex-acp` (Rust), built with Nix. The layer takes
  `pkgs.codex-acp` 0.13.0 from the flake's nixpkgs (Zed's adapter, which
  links codex-core `rust-v0.128.0` and does not call the CLI).
  `zed-industries/codex-acp` is archived (last release v0.16.0); development
  moved to `agentclientprotocol/codex-acp`, a TypeScript adapter (v2.16.1)
  over `codex app-server` that needs `@openai/codex` ^0.178. Moving to it is
  a follow-up: it needs a Nix build of the npm package and a newer `codex`
  than nixpkgs pins.
- CLI: `codex` (`pkgs.codex` 0.149.0), the `tty` surface. It shares
  `~/.codex` with the service but opens its own conversation.
- Credentials: `~/.codex/auth.json` as a file secret (`CODEX_AUTH`), or
  `OPENAI_API_KEY`. Until M6 lands file secrets, a service wrapper writes
  `CODEX_AUTH` from env to `~/.codex/auth.json` with mode 0600. It writes
  `{"OPENAI_API_KEY": …}` the same way when only the key is set, because
  codex-acp reads no credentials from env (see below). It rewrites the file
  only when the file is missing or the env value differs from the one it last
  wrote (a hash in `~/.codex/.rig-auth-source`), so tokens codex refreshed
  survive a restart with the same secret. `service:codex` is privileged under
  secret-guard. `~/.codex` is on `lifecycle.keepPaths`.
- Config: a `modules/harness/codex.nix` for skills and `AGENTS.md`, added when
  needed; not required for the first version.

## Agents

Add `agents/claude-code` and `agents/codex`, each composing the harness layer
plus the common development layers, so a box has something to list.

## Tests

- `nix flake check` builds both layers and agents.
- A runtime test starts each service with a fake credential and checks the ACP
  `initialize` handshake (no network call). For Claude this is the
  `bundled-claude-code-layer` flake check: it runs the materialized agent's
  `harness/claude/acp.sh` on the agent's package PATH in the build sandbox.
- Manual: a real turn with real credentials, before announcing the layers.

## To verify

- The adapter accepts `CLAUDE_CODE_OAUTH_TOKEN` the way the CLI does.
  **Yes** (claude-agent-acp 0.70.0 source): the adapter never reads it; every
  SDK query spawns the CLI with `{ ...process.env, ...providerEnv }`
  (`src/acp-agent.ts`), so the CLI sees the token the service got. Only a
  client-side `providers/set` or gateway `authenticate` blanks it, and the
  runtime sends neither. Not yet proven with a real token (manual test below).
- `codex-acp` reads `~/.codex/auth.json` and refreshes it in place (the file
  must stay writable in the session home). **Yes** (codex-acp 0.13.0 source,
  codex-login `rust-v0.128.0`). `CodexAgent::new` builds
  `AuthManager::shared(codex_home, enable_codex_api_key_env = false, …)` with
  the default `file` credential store, so the only source is
  `$CODEX_HOME/auth.json`. `OPENAI_API_KEY` and `CODEX_API_KEY` in env are
  read only by ACP `authenticate`, which then writes auth.json; the runtime
  never calls it, so without the file `session/new` returns "Authentication
  required". `AuthManager::auth()` refreshes stale ChatGPT tokens and
  `persist_tokens` saves them through `FileAuthStorage::save`, which opens the
  file with truncate (mode 0600 on create), so the file is rewritten in place
  and must be writable, not a store symlink.
- Both adapters advertise `loadSession` so `session/load` resumes the harness
  conversation. **Claude: yes.** `initialize` returns
  `agentCapabilities.loadSession: true` (plus `sessionCapabilities` `resume`,
  `list`, `fork`, `close`), checked by the `bundled-claude-code-layer` flake
  check. The ACP session id is the Claude Code session id; `session/load`
  resumes it through the SDK and replays the history as `session/update`s. **Codex: yes.** `initialize` returns
  `agentCapabilities.loadSession = true` (also `sessionCapabilities.list` and
  `close`); `load_session` finds the rollout under `~/.codex/sessions` by id.
  Checked live by the `bundled-codex-layer` flake check.

Measured on 2026-12-19 with a fake token: `initialize` answers in about 0.3 s
with or without network. `session/new` takes about 1 s online and about 19 s
with no network (CLI network timeouts), under the runtime's 30 s handshake
step, so a box with a slow or blocked egress still starts the service.
