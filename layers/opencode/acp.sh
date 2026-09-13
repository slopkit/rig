#!/usr/bin/env bash
# OpenCode ACP service helper. Materialized at harness/opencode/acp.sh.
# OPENCODE_ACP_LISTEN is host:port (rebound by the runtime).
set -euo pipefail
listen="${OPENCODE_ACP_LISTEN:-127.0.0.1:4096}"
host="${listen%:*}"
port="${listen##*:}"
exec opencode acp --cwd /home/agent/workdir --hostname "$host" --port "$port"
