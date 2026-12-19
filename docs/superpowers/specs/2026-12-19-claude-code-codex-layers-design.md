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
  `claude-agent-acp` and `claude-code` from the flake's pinned nixpkgs, so a
  `flake.lock` bump moves both: 0.70.0 and 2.1.245 when the layer was
  written, 0.117.0 and 2.1.347 after the 2026-12-19 lock update (nixpkgs
  2026-12-16). npm had 0.118.1 and 2.1.353 on 2026-12-19. nixpkgs wraps the adapter with `CLAUDE_CODE_EXECUTABLE` set to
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

- Adapter: `codex-acp`. The layer takes `pkgs.codex-acp` 2.9.0 from the
  flake's nixpkgs: the ACP project's TypeScript adapter
  (github.com/agentclientprotocol/codex-acp, npm
  `@agentclientprotocol/codex-acp`), which runs `codex app-server` and maps
  it to ACP. nixpkgs drops the npm-bundled Codex binaries and wraps the
  adapter with `CODEX_PATH` set to `pkgs.codex`. Zed's Rust adapter
  (`zed-industries/codex-acp`, 0.13.0 in the earlier lock) is archived and
  was replaced by the 2026-12-19 lock update. Upstream was at v2.16.1 that
  day; a lock bump moves the layer.
- CLI: `codex` (`pkgs.codex` 0.177.4), both the adapter's app-server and the
  `tty` surface, so they share one binary and one `~/.codex`. The terminal
  opens its own conversation.
- Credentials: `~/.codex/auth.json` as a file secret (`CODEX_AUTH`), or
  `OPENAI_API_KEY`. Until M6 lands file secrets, a service wrapper writes
  `CODEX_AUTH` from env to `~/.codex/auth.json` with mode 0600. It writes
  `{"OPENAI_API_KEY": …}` the same way when only the key is set, because the
  service reads no credentials from env (see below). It rewrites the file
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
  For Codex it is `bundled-codex-layer`: auth.json seeding with a stub, then
  `initialize` and `session/new` against the agent's adapter with a fake key.
- Manual: a real turn with real credentials, before announcing the layers.

## To verify

- The adapter accepts `CLAUDE_CODE_OAUTH_TOKEN` the way the CLI does.
  **Yes** (claude-agent-acp 0.70.0 source): the adapter never reads it; every
  SDK query spawns the CLI with `{ ...process.env, ...providerEnv }`
  (`src/acp-agent.ts`), so the CLI sees the token the service got. Only a
  client-side `providers/set` or gateway `authenticate` blanks it, and the
  runtime sends neither. Not yet proven with a real token (manual test below).
- `codex-acp` reads `~/.codex/auth.json` and refreshes it in place (the file
  must stay writable in the session home). **Yes** (codex-acp 2.9.0 source,
  codex 0.177.4, both from nixpkgs 2026-12-16). The adapter keeps no credentials;
  `codex app-server` does, with
  `AuthManager::shared_from_config(&config, enable_codex_api_key_env = false)`
  and the default `file` store, so the only source is `$CODEX_HOME/auth.json`.
  Before `session/new` the adapter sends `account/read`; with no account it
  throws `auth_required` unless `DEFAULT_AUTH_REQUEST` is set. `OPENAI_API_KEY`
  and `CODEX_API_KEY` in env are read only by ACP `authenticate` (method
  `api-key`), which logs the app-server in and so writes auth.json; the
  runtime never calls it. Measured: with only `OPENAI_API_KEY` in env,
  `session/new` returns "Authentication required"; with the wrapper's file it
  returns a session. Codex refreshes stale ChatGPT tokens and saves them
  through `FileAuthStorage::save`, which now writes a 0600 temp file in
  `~/.codex` and renames it over auth.json under a lock sidecar, so
  `~/.codex` must be writable and auth.json a plain file, not a store
  symlink. The adapter and the terminal run the same codex, so they share
  that lock.
- Both adapters advertise `loadSession` so `session/load` resumes the harness
  conversation. **Claude: yes.** `initialize` returns
  `agentCapabilities.loadSession: true` (plus `sessionCapabilities` `resume`,
  `list`, `fork`, `close`), checked by the `bundled-claude-code-layer` flake
  check. The ACP session id is the Claude Code session id; `session/load`
  resumes it through the SDK and replays the history as `session/update`s.
  **Codex: yes.** `initialize` returns `agentCapabilities.loadSession: true`
  (plus `sessionCapabilities` `resume`, `list`, `close`, `delete`, `fork`,
  `title`); `session/load` resumes the app-server thread, whose rollout lives
  under `~/.codex/sessions`. Checked by the `bundled-codex-layer` flake check.
- Codex models (for M1's composite ids): `session/new` returns
  `models.availableModels` from the model list built into codex, ids with the
  reasoning effort in brackets (`gpt-6.3-astra[low]`, `…[medium]`, …), also
  offline and with a fake key. `session/new` takes about 0.3 s online and
  about 9 s with no network (network timeouts), under the runtime's 30 s
  handshake step.

Claude Code, measured on 2026-12-19 with a fake token: `initialize` answers in about 0.3 s
with or without network. `session/new` takes about 1 s online and about 19 s
with no network (CLI network timeouts), under the runtime's 30 s handshake
step, so a box with a slow or blocked egress still starts the service.
