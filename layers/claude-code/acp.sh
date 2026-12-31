#!/usr/bin/env bash
# Claude Code ACP service. Materialized at harness/claude/acp.sh and started by
# the runtime as `services.claude`: ACP JSON-RPC on stdio, no listen port.
# claude-agent-acp drives the `claude` CLI through the Claude Agent SDK; the CLI
# reads CLAUDE_CODE_OAUTH_TOKEN or ANTHROPIC_API_KEY from the env it inherits.
set -euo pipefail
if [ -z "${CLAUDE_CODE_OAUTH_TOKEN:-}" ] && [ -z "${ANTHROPIC_API_KEY:-}" ] \
  && [ ! -s "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/.credentials.json" ]; then
  echo "claude-code: no credentials. Set CLAUDE_CODE_OAUTH_TOKEN (from \`claude setup-token\`) or ANTHROPIC_API_KEY in the runner's secrets." >&2
  exit 78
fi
cwd="${CLAUDE_ACP_CWD:-$HOME/workdir}"
mkdir -p "$cwd"
cd "$cwd"
# The agent's own `claude` (files.nix). Home files are not executable and the
# adapter needs a program, so it gets a copy.
if [ -r "$HOME/harness/claude/claude.sh" ]; then
  CLAUDE_CODE_EXECUTABLE="$(mktemp -d)/claude"
  install -m 0700 "$HOME/harness/claude/claude.sh" "$CLAUDE_CODE_EXECUTABLE"
  export CLAUDE_CODE_EXECUTABLE
fi
exec claude-agent-acp
