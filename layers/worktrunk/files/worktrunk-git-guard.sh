#!/usr/bin/env bash
# rig worktrunk layer — portable `tool.before` guard against raw `git worktree`.
#
# Reads the pending Bash command from either harness surface:
#   Claude Code — stdin JSON: `.tool_name == "Bash"`, `.tool_input.command`
#   OpenCode    — $KIT_HOOK_META JSON: `.output.args.command`
# stdin is read only when KIT_HOOK_META is unset, so an OpenCode hook (which
# inherits the server's stdin) never blocks. OpenCode omits `output` when the
# payload would overflow one env string (layers/opencode/files.nix), so a
# missing command fails open.
#
# No `set -e` on purpose: OpenCode blocks the tool call on any non-zero exit,
# so every parse or lookup failure here has to reach an explicit `exit 0`.
#
# The matcher is a string heuristic; anything it cannot parse fails open.
set -uo pipefail

command_text=""

if [ -n "${KIT_HOOK_META:-}" ]; then
  command_text=$(printf '%s' "$KIT_HOOK_META" | jq -r 'try (.output.args.command // "") catch ""' 2>/dev/null) || exit 0
else
  # Fail open (and never hang on a TTY) when nothing is piped in.
  if [ -t 0 ]; then
    exit 0
  fi
  payload=$(cat 2>/dev/null) || exit 0
  command_text=$(printf '%s' "$payload" | jq -r 'try (select(.tool_name == "Bash") | .tool_input.command // "") catch ""' 2>/dev/null) || exit 0
fi

if [ -z "$command_text" ]; then
  exit 0
fi

# `git` (optionally `git -C <path>`) whose subcommand is `worktree`.
pattern='(^|[^[:alnum:]_.-])git([[:space:]]+-C[[:space:]]+[^[:space:]]+)?[[:space:]]+worktree([[:space:]]|$)'

if ! printf '%s' "$command_text" | grep -Eq "$pattern"; then
  exit 0
fi

cat >&2 <<'EOF'
rig: blocked — raw `git worktree` is not allowed in agent sessions.

Manage worktrees with `wt` (worktrunk) instead:
  wt switch --create <branch> --no-cd   create or switch to a worktree
  wt list                               list worktrees
  wt remove <branch>                    remove a worktree and its branch
  wt merge                              merge the current worktree, then clean up

Re-run the command with the `wt` equivalent above.
EOF

exit 2
