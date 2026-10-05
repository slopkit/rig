# Worktrunk layer: `wt`, the worktree skill, and a raw `git worktree` guard

Status: draft (kit::spec). Scope: add a composable `worktrunk` layer that ships the
`wt` CLI, the upstream worktrunk skill, and a portable `tool.before` hook that blocks
direct `git worktree` in agent sessions and points the agent at `wt` instead.

## Problem Statement

Agents in this repo run 5–10 parallel worktrees by hand. Today that means typing
`git worktree add -b feat ../repo.feat`, then `cd`, remembering to `git worktree
remove` and `git branch -d`, and tracking which path maps to which branch. Worktrunk
(`wt`) collapses that to `wt switch`, `wt list`, `wt remove`, `wt merge`, with hooks,
copy-on-write build caches, and per-worktree services.

Nothing in `layers/` provides `wt`, teaches it, or steers agents off the clunky raw
git path. There is no `worktrunk` layer; `layers/git` only ships `gitMinimal` and a
local-VCS skill.

The specific failure this prevents: an agent reaches for `git worktree add`/`remove`
because that is what it knows, producing non-canonical paths, orphan branches, and a
worktree layout that `wt` (and any teammate) cannot reason about.

## Solution

Add `layers/worktrunk`:

- **Binary.** `pkgs.worktrunk` (currently 0.74.0) provides `wt`. Compose `layers.git`
  for the base VCS toolchain.
- **Skill.** Pin the upstream `skills/worktrunk` skill from `max-sixty/worktrunk` at
  the revision that matches the packaged binary (`v0.74.0`), via the existing
  `repo` + `rev` + SRI `hash` skill path. It is the canonical, maintained guidance and
  loads only when triggered; its `reference/*.md` files are read on demand, so idle
  context stays small. Do not copy its SKILL.md or reference tree into this repo, and
  do not add a second hand-written copy.
- **Guard hook.** A portable `tool.before` hook runs a small shell script that reads
  the pending Bash command and, when it invokes `git worktree`, exits non-zero with a
  message that shows the `wt` equivalents. Claude Code and OpenCode both map
  `tool.before` today (`modules/harness/claude.nix`, `layers/opencode/files.nix`).
- **One generic enabler.** OpenCode's generated plugin currently passes only
  `tool.execute.before`'s `input` into `KIT_HOOK_META`; the Bash command lives in
  `output.args.command`. Pass `output` too, and reject a failing hook with the hook's
  captured stderr so the `wt` suggestion reaches the model, not just the server log.

## Delivery shape

- **Size:** tiny (hours of work, a handful of files, one shippable change).
- **Shape:** single-task — one `kit::task` MR. No epic, no milestone.
- **Rationale:** the OpenCode metadata change exists only to make this layer's guard
  function on the OpenCode surface. Splitting the layer and the plugin change produces
  a guard that silently does nothing for OpenCode agents, so they ship together.

## User Stories

1. As an agent, I want `wt` on `PATH`, so that I can create, list, merge, and remove
   worktrees with one command each.
2. As an agent, I want the worktrunk skill available, so that I know how `wt` selects
   a worktree, how its config and hooks work, and the non-interactive rules.
3. As an agent that reaches for `git worktree add`, I want to be stopped and told the
   `wt` command to use instead, so that I do not create non-canonical worktrees.
4. As a maintainer, I want the guard to run on both harnesses (Claude Code, OpenCode),
   so that the rule holds regardless of the agent runtime.
5. As a maintainer, I want the layer opt-in (no shipped agent composes it), so that
   only agents that want worktree workflows pay for it.

## Acceptance

- `layers/worktrunk` exists as a layer flake (`default.nix` + `flake.nix`) that composes
  `layers.git`, declares `pkgs.worktrunk` in `packages`, and declares the pinned
  upstream `worktrunk` skill (`repo = "max-sixty/worktrunk"`, `rev = "v0.74.0"`,
  `skill = "worktrunk"`, and the matching SRI `hash`).
- A materialized agent that composes `worktrunk` has:
  - `skills/worktrunk/SKILL.md` and the `skills/worktrunk/reference/` tree.
  - `.rig/worktrunk-git-guard.sh` (the guard, invoked with `bash`).
  - a `.claude/settings.json` `PreToolUse` hook whose command runs the guard.
  - `harness/opencode/opencode-kit-hooks.js` with a `tool.execute.before` hook that
    includes the tool `output` in its `KIT_HOOK_META` and rejects with the hook's stderr.
- The generated OpenCode plugin passes `output` into the `tool.before` metadata (the
  existing `opencode-generation` check is updated to assert this).
- Running the guard:
  - with Claude-style stdin `{"tool_name":"Bash","tool_input":{"command":"git worktree add -b x ../r.x"}}`
    exits `2` and writes a message naming `wt switch`;
  - with Claude-style stdin for `git status` exits `0`;
  - with `KIT_HOOK_META` whose `output.args.command` is `git worktree remove ../r.x`
    exits `2`; with no command, exits `0`.
- `bun run test:nix` (`nix flake check`) passes.

## Implementation Decisions

### Layer shape

- `layers/worktrunk/default.nix`, `layers/worktrunk/flake.nix` (thin `layer =
  import ./default.nix`, like every other layer).
- `compose = [ layers.git ]`. Base is prepended automatically; do not list it.
- `packages = [ pkgs.worktrunk ]`. The binary is `wt`; `git-wt` is the Windows alias
  and is not needed.
- `sandbox.fs.writeAllow = [ "/home/agent" ]`: worktrees land as siblings of the
  session workdir (`/home/agent/workdir` → `/home/agent/<name>`), and `wt` writes
  `~/.config/worktrunk` and `~/.cache/worktrunk`. Do not add egress here; forge and
  model domains come from the composed `git`/`gitlab`/`github`/`deepseek` layers.
- Keep the layer opt-in. No shipped agent in `agents/` gains `worktrunk` in this work.

### Skill pin

- `skills = [{ name = "worktrunk"; repo = "max-sixty/worktrunk"; skill = "worktrunk";
  rev = "v0.74.0"; hash = "sha256-uSGGnQ8VmkbSuy8RrdRXEc4thNTlXfdsIolp2wWrGAk="; }]`.
- That SRI hash is `pkgs.fetchFromGitHub` over the `v0.74.0` tree (verified; a wrong
  or changed tree fails the build). If `nixpkgs` bumps `worktrunk`, bump `rev` and
  `hash` in the same change so the skill and binary stay on one version.
- Do not vendor the upstream `wt-switch-create` skill: it depends on Claude Code's
  `EnterWorktree` / `WorktreeCreate` hook, which no rig harness emits.

### Guard hook

- `files.".rig/worktrunk-git-guard.sh"` holds the script; the layer declares
  `hooks = [{ id = "tool.before"; command = "bash \"$HOME/.rig/worktrunk-git-guard.sh\""; }]`.
  Keep the logic in the file, not inline in `default.nix`, so it is readable and a
  flake check can run it directly.
- The script extracts the command from either surface:
  - Claude Code: stdin JSON, `.tool_name == "Bash"`, `.tool_input.command`.
  - OpenCode: `$KIT_HOOK_META` JSON, `.output.args.command`.
  Read stdin only when `KIT_HOOK_META` is unset, so OpenCode (which inherits stdin from
  the server) does not block.
- Match a `git` invocation whose subcommand is `worktree`, tolerating a leading
  `git -C <path>`. Use `jq` (always present via base). Fail open: any parse error, an
  unknown tool, or a missing command exits `0`.
- On a match, print to stderr the block notice and the `wt` replacements
  (`wt switch --create <branch> --no-cd`, `wt list`, `wt remove <branch>`, `wt merge`)
  and exit `2`. Claude Code blocks on exit `2` and shows stderr to the model;
  OpenCode blocks on any non-zero exit (see the enabler below).
- The matcher is a heuristic over the command string; quoted text that happens to
  contain `git worktree` may also match. Acceptable for a guard; do not build a shell
  parser.

### OpenCode `tool.before` enabler

In `layers/opencode/files.nix`:

- `toolBeforeBlock`: emit `{ hook: 'tool.before', layer, input, output }` (add
  `output`) so the hook can read `output.args.command`.
- `runHookFn`: capture the hook command's stderr and, on non-zero exit, reject with the
  captured stderr text (falling back to `hook failed: <command>` when empty). Keep
  existing stdout/stderr visible. This is generic; it improves every blocking hook and
  lets the worktrunk suggestion reach the model on OpenCode.
- No change to `modules/harness/claude.nix`: it already emits `PreToolUse` commands
  with stdin JSON and blocks on exit `2`.

### Agent guidance

- `files."AGENTS.md"` (mergeable) gains one line: worktrees are managed with `wt`;
  raw `git worktree` is blocked and the hook names the replacement. Keep it to one
  line — AGENTS.md is loaded every session.

### Docs

- No ADR and no `docs/superpowers/` spec. The layer `description` and the skill carry
  the documentation; the Documenter agent handles post-merge docs if any.

## Testing Decisions

Prove external behavior: the composed declarations, the files a materialize produces,
and the guard's exit code/output for each harness's event shape. Do not assert the
guard's internals line by line.

- Root `flake.nix` `bundledChecks`: add `bundled-worktrunk-layer` asserting the layer
  composes `git`, declares `pkgs.worktrunk`, and declares exactly the pinned
  `worktrunk` skill (`repo`, `rev`, `skill`).
- `modules/agent/flake.nix` `checks`: add a `worktrunk-layer` check that materializes a
  synthetic agent composing `base` + `worktrunk` and asserts:
  - `skills/worktrunk/SKILL.md` and a `skills/worktrunk/reference/*.md` file exist.
  - `.rig/worktrunk-git-guard.sh` exists.
  - `.claude/settings.json` contains a `PreToolUse` command referencing the guard.
  - The OpenCode plugin (materialize the same agent with the `opencode` layer, or reuse
    `opencode-generation`) contains `tool.execute.before` and passes `output` (update
    the existing grep to `input, output`).
  - Run the guard (with `jq` on `PATH`) against the three payloads in Acceptance and
    assert the exit codes; assert the block message mentions `wt switch`.
- Keep the guard invocation in the check harness-agnostic: pipe Claude-style JSON via
  stdin for one case and set `KIT_HOOK_META` for another.
- Do not add a live `wt` smoke: `wt` needs a git repo and network-free config; the
  binary's presence is enough for composition. The behavioral coverage is the guard.

## Out of Scope

- A native OpenCode harness tool for worktrees. Tool definitions are resident in the
  model's context every turn; the skill plus `wt` keeps per-turn context smaller.
- Bridging Claude Code's `EnterWorktree` / `WorktreeCreate` to `wt` (the upstream
  Claude plugin). Rig's Claude harness does not emit those events.
- Shell integration (`wt config shell install`) and activity markers.
- Blocking anything other than `git worktree`.
- Adding `worktrunk` to any shipped agent.

## Further Notes

- Verified against this checkout: `pkgs.worktrunk` is 0.74.0 and ships `wt`;
  `pkgs.fetchFromGitHub` resolves `v0.74.0` at the hash above; `skills/worktrunk/`
  exists at that tag with its `reference/` tree; `tool.before` maps to Claude
  `PreToolUse` and to the OpenCode plugin's `tool.execute.before`.
- The OpenCode plugin change touches a shared file; run the full `nix flake check`
  (`bun run test:nix`) so the existing `opencode-generation` check (updated here) and
  the hook behavior checks stay green.
- Dispatch: this is a `kit::spec` MR; the Scaffolder sizes it and, per the delivery
  shape, lands it as one task. Do not hand-edit `runtime`/`rig` versions — a new layer
  does not change the runtime contract.
