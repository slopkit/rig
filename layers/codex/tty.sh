#!/usr/bin/env bash
# Codex terminal surface. Materialized at harness/codex/tty.sh and run by
# `rig attach` in a PTY. It reads the ~/.codex/auth.json the codex service
# wrote; it does not write credentials itself, because under secret-guard this
# process sees fake secret values.
set -euo pipefail
cwd="${CODEX_ACP_CWD:-$HOME/workdir}"
mkdir -p "$cwd"
exec codex --cd "$cwd" "$@"
