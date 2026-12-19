#!/usr/bin/env bash
# Codex ACP service. Materialized at harness/codex/acp.sh. codex-acp speaks ACP
# on stdio; the runtime keeps stdin open for the session's lifetime.
#
# codex-acp runs `codex app-server`, which reads credentials only from
# $CODEX_HOME/auth.json. OPENAI_API_KEY in env is used only when an ACP client
# calls `authenticate`, and the runtime does not. So before exec this writes
# the file from the environment: CODEX_AUTH verbatim (a ChatGPT login), else
# an API-key file from OPENAI_API_KEY.
#
# Codex replaces auth.json when it refreshes ChatGPT tokens, and the old
# refresh token stops working. The file therefore stays a plain 0600 file in
# a writable ~/.codex, and it is rewritten only when it is missing or when the
# env value is not the one last written (recorded as a hash next to it). A
# restart with the same CODEX_AUTH keeps the refreshed tokens.
set -euo pipefail
umask 077
codex_home="${CODEX_HOME:-$HOME/.codex}"
auth="$codex_home/auth.json"
stamp="$codex_home/.rig-auth-source"
mkdir -p "$codex_home"

hash() { sha256sum | cut -d' ' -f1; }

seed() {
  local content="$1" want tmp
  want="$(printf '%s' "$content" | hash)"
  if [ -f "$auth" ] && [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$want" ]; then
    return 0
  fi
  if [ ! -f "$auth" ] || [ "$(hash <"$auth")" != "$want" ]; then
    tmp="$(mktemp "$codex_home/.auth.json.XXXXXX")"
    printf '%s' "$content" >"$tmp"
    chmod 600 "$tmp"
    mv -f "$tmp" "$auth"
  fi
  printf '%s\n' "$want" >"$stamp"
}

if [ -n "${CODEX_AUTH:-}" ]; then
  seed "$CODEX_AUTH"
elif [ -n "${OPENAI_API_KEY:-}" ]; then
  case "$OPENAI_API_KEY" in
    *[!A-Za-z0-9_.-]*)
      echo "codex: OPENAI_API_KEY has characters an API key does not; not writing auth.json" >&2
      ;;
    *) seed "{\"OPENAI_API_KEY\":\"$OPENAI_API_KEY\"}" ;;
  esac
elif [ ! -f "$auth" ]; then
  echo "codex: no CODEX_AUTH, OPENAI_API_KEY or $auth; sessions will fail with auth_required" >&2
fi

exec codex-acp
