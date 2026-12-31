#!/usr/bin/env bash
# Claude Code terminal surface. Materialized at harness/claude/tty.sh and run by
# `rig attach` in a PTY. The ACP session id the runtime records in
# acp-session.json is the Claude Code session id, so once that conversation has
# a transcript the TUI opens it. `--fork-session` gives the TUI its own branch:
# the ACP service keeps writing the original, and two writers on one transcript
# would interleave.
set -euo pipefail
args=()
if [ -r "$HOME/acp-session.json" ]; then
  id="$(sed -n 's/.*"sessionId"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$HOME/acp-session.json" | head -n 1)"
  if [ -n "$id" ] && compgen -G "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/projects/*/$id.jsonl" >/dev/null; then
    args=(--resume "$id" --fork-session)
  fi
fi
if [ -r "$HOME/harness/claude/claude.sh" ]; then
  exec sh "$HOME/harness/claude/claude.sh" "${args[@]}"
fi
exec claude "${args[@]}"
