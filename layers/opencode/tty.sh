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
# The layers' MCP servers, on top of every other config OpenCode reads, the
# session's own OPENCODE_CONFIG_CONTENT included. The runtime hands them to the
# ACP service itself. A server inherits OpenCode's environment, so leaving out
# what is set there makes the session's value win. What the sandbox sets in
# every session is no such value: there the layer's wins.
if [ -r "$HOME/harness/opencode/tty.json" ]; then
  # shellcheck disable=SC2016 # $sandbox and $session are jq's.
  if content="$(jq -c '
    ["PATH", "HOME", "TMPDIR", "TERM", "PWD", "SHLVL", "SHELL", "PS1", "PAGER", "GIT_PAGER", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME",
      "SSL_CERT_FILE", "NIX_SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS", "GIT_SSL_CAINFO", "CURL_CA_BUNDLE"] as $sandbox
    | (env.OPENCODE_CONFIG_CONTENT // "" | if test("^\\s*$") then {} else fromjson end) as $session
    | .mcp.servers[].environment |= with_entries(select(.key | IN($sandbox[]) or (in(env) | not)))
    | . * $session' "$HOME/harness/opencode/tty.json")"; then
    export OPENCODE_CONFIG_CONTENT="$content"
  else
    echo "rig: the layers' MCP servers are left out of this terminal" >&2
  fi
fi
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
