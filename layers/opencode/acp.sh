#!/usr/bin/env bash
# OpenCode ACP service. Materialized at harness/opencode/acp.sh and started by
# the runtime as `services.opencode`: ACP JSON-RPC on stdio, no listen port.
# `opencode acp` runs its own private server (`opencode serve --stdio`) and
# exits when stdin closes. It has no `--cwd`: it starts in the working
# directory, and `session/new` carries the cwd of each conversation.
set -euo pipefail
cwd="${OPENCODE_ACP_CWD:-$HOME/workdir}"
mkdir -p "$cwd"
cd "$cwd"
exec opencode acp
