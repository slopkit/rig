#!/usr/bin/env bash
# OpenCode terminal surface. Materialized at harness/opencode/tty.sh and run by
# `rig attach` in a PTY. OpenCode 2.x has no `attach`, and the server
# `opencode acp` drives is private (random port and password), so the TUI runs
# its own private server (`--standalone`) on the same session store
# (~/.local/share/opencode). Once the conversation the runtime records in
# acp-session.json is stored, the TUI opens a fork of it: the ACP service keeps
# the original, and two servers running turns in one session would race.
# `--standalone` also keeps the TUI from starting OpenCode's background
# service, whose startup sweep resumes turns it takes for orphaned, including
# the ones the ACP service is running.
set -euo pipefail
cwd="${OPENCODE_ACP_CWD:-$HOME/workdir}"
mkdir -p "$cwd"
cd "$cwd"
args=(--standalone)
if [ -r "$HOME/acp-session.json" ]; then
  id="$(sed -n 's/.*"sessionId"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$HOME/acp-session.json" | head -n 1)"
  if [ -n "$id" ]; then
    fork="$(opencode api --standalone POST "/api/session/$id/fork" --data '{}' 2>/dev/null \
      | grep -o '"id":"ses[^"]*"' | head -n 1 | cut -d'"' -f4)" || fork=""
    [ -n "$fork" ] && args+=(--session "$fork")
  fi
fi
exec opencode "${args[@]}"
