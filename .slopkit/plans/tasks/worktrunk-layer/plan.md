---
title: "Worktrunk layer: wt, worktree skill, git worktree guard"
status: "status::draft"
kind: task
spec: worktrunk-layer
source_mr_iid: 12
split_from_mr_iid: 12
---
Read `.slopkit/specs/worktrunk-layer/SPEC.md` first — it holds the decisions and acceptance. This is the whole spec as one shippable change; do not split the layer from the OpenCode plugin change.

## Goal

`layers/worktrunk` composes `layers.git`, ships `pkgs.worktrunk` (`wt`) and the pinned upstream worktrunk skill, and installs a portable `tool.before` guard that blocks raw `git worktree` and names the `wt` replacement on both Claude Code and OpenCode. The layer stays opt-in: no agent in `agents/` composes it.

## Steps

1. **Layer flake.** `layers/worktrunk/default.nix` + thin `layers/worktrunk/flake.nix` (`layer = import ./default.nix`), modeled on an existing layer.
   - `compose = [ git ]` (base is prepended automatically — do not list it).
   - `packages = [ pkgs.worktrunk ]`.
   - `sandbox.fs.writeAllow = [ "/home/agent" ]`.
   - Pin the skill exactly as in the SPEC's Skill pin section: `name = "worktrunk"`, `repo = "max-sixty/worktrunk"`, `skill = "worktrunk"`, `rev = "v0.74.0"`, `hash = "sha256-uSGGnQ8VmkbSuy8RrdRXEc4thNTlXfdsIolp2wWrGAk="`. Do not vendor SKILL.md or `reference/*.md`.
   - One-sentence `description`.
2. **Guard.** A real file (e.g. `layers/worktrunk/files/worktrunk-git-guard.sh`) read into `files.".rig/worktrunk-git-guard.sh"` — not a heredoc in `default.nix`. Declare `hooks = [{ id = "tool.before"; command = "bash \"$HOME/.rig/worktrunk-git-guard.sh\""; }]`.
   - Read stdin JSON only when `KIT_HOOK_META` is unset (Claude: `.tool_name == "Bash"`, `.tool_input.command`). Otherwise parse `$KIT_HOOK_META` `.output.args.command` (OpenCode).
   - Match a `git` invocation whose subcommand is `worktree`, tolerating a leading `git -C <path>`. Use `jq` from base.
   - On match: stderr block notice + the `wt` replacements (`wt switch --create <branch> --no-cd`, `wt list`, `wt remove <branch>`, `wt merge`), exit `2`. Fail open (exit `0`) on parse error, unknown tool, or missing command.
   - String heuristic only; do not build a shell parser.
3. **OpenCode enabler** in `layers/opencode/files.nix`:
   - `toolBeforeBlock`: include `output` in the emitted `{ hook, layer, input, output }`.
   - `runHookFn`: capture the hook's stderr and, on non-zero exit, reject with the captured stderr (fallback `hook failed: <command>` when empty); keep existing stdout/stderr visible. Generic change — it improves every blocking hook.
   - Do not touch `modules/harness/claude.nix`.
4. **AGENTS.md** (mergeable `files` entry): one line — worktrees are managed with `wt`; raw `git worktree` is blocked and the hook names the replacement.
5. **Checks.**
   - Root `flake.nix` `bundledChecks`: `bundled-worktrunk-layer` — the layer composes `git`, declares `pkgs.worktrunk`, and declares exactly the pinned `worktrunk` skill (`repo`, `rev`, `skill`).
   - `modules/agent/flake.nix` `checks`: a `worktrunk-layer` check materializing a synthetic `base` + `worktrunk` agent and asserting `skills/worktrunk/SKILL.md`, a `skills/worktrunk/reference/*.md`, `.rig/worktrunk-git-guard.sh`, a `.claude/settings.json` `PreToolUse` command referencing the guard, and the OpenCode plugin (via `opencode-generation` or a second materialize) containing `tool.execute.before` passing `output` — update the existing grep to `input, output`.
   - Run the guard with `jq` on `PATH`: Claude-style stdin `{"tool_name":"Bash","tool_input":{"command":"git worktree add -b x ../r.x"}}` → exit `2` mentioning `wt switch`; `git status` → `0`; `KIT_HOOK_META` with `output.args.command = "git worktree remove ../r.x"` → `2`; no command → `0`.
6. Run `bun run test:nix` (full `nix flake check`) — the OpenCode plugin file is shared, so the existing checks must stay green.

## Done when

- Every Acceptance bullet in the SPEC holds.
- `bun run test:nix` passes.

## Out of scope

- A native OpenCode worktree tool; bridging Claude's `EnterWorktree`/`WorktreeCreate`; `wt config shell install`; blocking anything but `git worktree`; adding `worktrunk` to any shipped agent; an ADR or `docs/superpowers/` spec; runtime/rig version bumps.

## Notes

- Keep `pkgs.worktrunk` and the skill pin on one version: a nixpkgs bump means bumping `rev` + `hash` in the same change.
- No live `wt` smoke test: the binary's presence in the composition is enough; the guard is the behavioral coverage.
