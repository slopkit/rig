#!/usr/bin/env bash
# Run the unslop-sample agent: compose → load secrets → OpenCode (DeepSeek).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

ENV_FILE="${KIT_SAMPLE_ENV:-$ROOT/.env.unslop-sample}"
AGENT_OUT="${AGENT_DIR:-$ROOT/.agent}"
OPENCODE_BIN="${OPENCODE_BIN:-$ROOT/.kit/tools/node_modules/.bin/opencode}"

echo "==> compose unslop-sample (OpenCode harness)"
bun run ./kit/src/index.ts compose unslop-sample --harness opencode

if [[ ! -f "$ENV_FILE" ]]; then
  echo "==> generating $ENV_FILE (demo SSH key; set DEEPSEEK_API_KEY yourself)"
  umask 077
  KEY_DIR=$(mktemp -d /tmp/kit-sample-ssh-XXXXXX)
  ssh-keygen -t ed25519 -N "" -f "$KEY_DIR/id_ed25519" -C "kit-unslop-sample" >/dev/null
  {
    echo "# Local secrets for unslop-sample (do not commit)"
    echo "# Exported env vars win over values in this file."
    echo "DEEPSEEK_API_KEY=${DEEPSEEK_API_KEY:-}"
    echo "GIT_SSH_PRIVATE_KEY<<KIT_SSH_EOF"
    cat "$KEY_DIR/id_ed25519"
    echo "KIT_SSH_EOF"
  } > "$ENV_FILE"
  echo "    wrote demo GIT_SSH_PRIVATE_KEY"
  echo "    public key → $KEY_DIR/id_ed25519.pub"
fi

# Load dotenv-style + bash heredoc vars. Already-exported non-empty values win
# (so `export DEEPSEEK_API_KEY=…` is not clobbered by an empty line in the file).
set_from_file() {
  local var="$1" val="$2"
  local cur="${!var-}"
  if [[ -n "$cur" ]]; then
    return 0
  fi
  printf -v "$var" '%s' "$val"
  export "$var"
}

while IFS= read -r line || [[ -n "$line" ]]; do
  [[ -z "$line" || "$line" =~ ^# ]] && continue
  if [[ "$line" == *'<<'* ]]; then
    var="${line%%<<*}"
    end="${line##*<<}"
    body=""
    while IFS= read -r hline; do
      [[ "$hline" == "$end" ]] && break
      body+="$hline"$'\n'
    done
    set_from_file "$var" "$body"
  elif [[ "$line" == *=* ]]; then
    var="${line%%=*}"
    val="${line#*=}"
    val="${val#\"}"
    val="${val%\"}"
    set_from_file "$var" "$val"
  fi
done < "$ENV_FILE"

if [[ -z "${DEEPSEEK_API_KEY:-}" || "${DEEPSEEK_API_KEY}" == sk-PLACEHOLDER* ]]; then
  echo "error: DEEPSEEK_API_KEY is missing or still a placeholder." >&2
  echo "  export DEEPSEEK_API_KEY=sk-... && bash scripts/run-unslop-sample.sh" >&2
  echo "  or put the key in $ENV_FILE" >&2
  exit 1
fi
if [[ -z "${GIT_SSH_PRIVATE_KEY:-}" ]]; then
  echo "error: GIT_SSH_PRIVATE_KEY is empty (export it or set it in $ENV_FILE)." >&2
  exit 1
fi
export DEEPSEEK_API_KEY GIT_SSH_PRIVATE_KEY

echo "==> secrets: DEEPSEEK_API_KEY set (${#DEEPSEEK_API_KEY} chars), GIT_SSH_PRIVATE_KEY set"
echo "==> SSH setup from secret"
eval "$(bash "$AGENT_OUT/bin/kit-ssh-setup" | tail -n 2)"

if [[ ! -x "$OPENCODE_BIN" ]]; then
  echo "==> installing opencode-ai into .kit/tools"
  mkdir -p "$ROOT/.kit/tools"
  (cd "$ROOT/.kit/tools" && npm init -y >/dev/null 2>&1 && npm install opencode-ai@1.18.25)
fi

echo "==> git: $(command -v git) ($(git --version))"
echo "==> ssh: $(command -v ssh)"
echo "==> opencode: $OPENCODE_BIN ($("$OPENCODE_BIN" --version 2>/dev/null || echo '?'))"

PROMPT="${*:-Unslop this sentence in one short rewrite: Utilizing cutting-edge synergies, we endeavor to leverage holistic paradigms going forward.}"
cd "$AGENT_OUT"
echo "==> OpenCode run (DeepSeek)"
exec "$OPENCODE_BIN" run --model deepseek/deepseek-chat "$PROMPT"
