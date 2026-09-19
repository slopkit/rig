#!/usr/bin/env bash
# OpenCode ACP service helper. Materialized at harness/opencode/acp.sh.
# OPENCODE_ACP_LISTEN is host:port (rebound by the runtime).
set -euo pipefail
listen="${OPENCODE_ACP_LISTEN:-127.0.0.1:4096}"
host="${listen%:*}"
port="${listen##*:}"
cwd="${OPENCODE_ACP_CWD:-$HOME/workdir}"
mkdir -p "$cwd"
exec opencode acp --cwd "$cwd" --hostname "$host" --port "$port"
