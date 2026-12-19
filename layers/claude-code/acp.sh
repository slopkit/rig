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
exec claude-agent-acp
