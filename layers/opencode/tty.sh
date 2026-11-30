#!/usr/bin/env bash
# OpenCode terminal surface. Materialized at harness/opencode/tty.sh and run by
# `rig attach` in a PTY. The runtime hands it the opencode service's rebound
# env, so OPENCODE_ACP_LISTEN names the server this session started; the TUI
# opens the conversation the runtime's ACP client is driving.
set -euo pipefail
listen="${OPENCODE_ACP_LISTEN:-127.0.0.1:4096}"
cwd="${OPENCODE_ACP_CWD:-$HOME/workdir}"
args=(attach "http://$listen" --dir "$cwd")
if [ -r "$HOME/acp-session.json" ]; then
  id="$(sed -n 's/.*"sessionId"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$HOME/acp-session.json" | head -n 1)"
  [ -n "$id" ] && args+=(--session "$id")
fi
exec opencode "${args[@]}"
