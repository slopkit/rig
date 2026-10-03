#!/usr/bin/env bash
# End-to-end exercise of the whole rig tool. Runs *inside* a throwaway
# container (see run.sh) so nothing leaks onto the developer machine.
#
# Nothing here is wired into CI: it pulls real images from repo.slopkit.dev,
# bootstraps nix-portable, and builds/realizes a session root, so it needs
# network, a privileged container, and several minutes.
set -euo pipefail

export PATH="$HOME/.local/bin:$PATH"
export DEBIAN_FRONTEND=noninteractive

trap 'rc=$?; if [ "$rc" -ne 0 ]; then
  printf "\n--- debug: runtime.log ---\n"; cat "$HOME/.config/rig/runtime.log" 2>/dev/null || true
  printf "\n--- debug: rig cache ---\n"; find "$HOME/.cache/rig" -maxdepth 4 2>/dev/null | head -40 || true
  printf "\n--- debug: data dir ---\n"; find "$HOME/.local/share/rig" -maxdepth 2 2>/dev/null | head -20 || true
fi' EXIT

say()  { printf '\n\033[1;36m==> %s\033[0m\n' "$*"; }
ok()   { printf '\033[1;32m  ok:\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31mFAIL: %s\033[0m\n' "$*" >&2; exit 1; }

must_contain() {
  local haystack="$1" needle="$2" what="$3"
  case "$haystack" in
    *"$needle"*) ok "$what" ;;
    *) fail "$what: missing '$needle' in output:
$haystack" ;;
  esac
}

AGENT="${RIG_E2E_AGENT:?RIG_E2E_AGENT is required}"
SESSION="${RIG_E2E_SESSION:?RIG_E2E_SESSION is required}"
PORT="${RIG_E2E_PORT:-18080}"
SOURCE="${RIG_E2E_SOURCE:-install}"
INSTALL_URL="${RIG_E2E_INSTALL_URL:-https://rig.slopkit.dev/install.sh}"

say "install base tools"
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  curl git ca-certificates xz-utils gzip tar procps >/dev/null
rm -rf /var/lib/apt/lists/*
ok "curl git ca-certificates"

say "install rig"
if [ "$SOURCE" = "bin" ]; then
  # The published installer only exists to provide nix-portable + bwrap here;
  # we then replace the CLI and runtime with the caller's builds.
  curl -fsSL "$INSTALL_URL" | RIG_VERSION="${RIG_VERSION:-latest}" bash
  [ -n "${RIG_E2E_RIG_BIN:-}" ] || fail "RIG_E2E_RIG_BIN is required for source=bin"
  [ -x "${RIG_E2E_RUNTIME_BIN:-}" ] || fail "RIG_E2E_RUNTIME_BIN is required for source=bin"
  cp "$RIG_E2E_RIG_BIN" "$HOME/.local/bin/rig"
  chmod +x "$HOME/.local/bin/rig"
  export RIG_RUNTIME_BIN="$RIG_E2E_RUNTIME_BIN"
  ok "installed CLI from $RIG_E2E_RIG_BIN, runtime from $RIG_RUNTIME_BIN"
else
  RIG_VERSION="${RIG_VERSION:-latest}" \
    bash -c "curl -fsSL '$INSTALL_URL' | bash"
  ok "installed via $INSTALL_URL"
fi

command -v rig >/dev/null || fail "rig not on PATH after install"
command -v nix >/dev/null || fail "nix not available after install"
if ! command -v bwrap >/dev/null; then
  echo "rig: no bwrap on PATH — session create will fail" >&2
fi

say "rig version"
VERSION_OUT="$(rig version)"
echo "$VERSION_OUT"
[ -n "$VERSION_OUT" ] || fail "empty version output"
ok "version prints"

say "disable telemetry for this run"
rig config analytics off
ok "analytics off"

say "start background runtime on :$PORT"
rig runtime start --port "$PORT"
rig runtime status --json

say "authoring: workspace new"
WS=/tmp/rig-e2e-ws
rig workspace new "$WS"
[ -f "$WS/flake.nix" ] || fail "workspace new did not create flake.nix"
ok "workspace scaffolded at $WS"

say "pull $AGENT"
rig pull "$AGENT"
ok "pulled"

# Leaf artifact name: strip `<repo>/` and `:tag`/`@tag`.
AGENT_LEAF="${AGENT##*/}"
AGENT_LEAF="${AGENT_LEAF%%:*}"; AGENT_LEAF="${AGENT_LEAF%%@*}"

say "agent list (pulled)"
AGENTS_OUT="$(rig agent list --pulled)"
echo "$AGENTS_OUT"
must_contain "$AGENTS_OUT" "$AGENT_LEAF" "pulled agent '$AGENT_LEAF' is listed"

say "layer list (pulled)"
rig layer list --pulled || true

say "session create $SESSION"
CREATE="$(rig session create --agent "$AGENT" --name "$SESSION" --backend nix)"
echo "$CREATE"
must_contain "$CREATE" "$SESSION" "session create mentions the name"

say "session list"
rig session list

say "session get"
rig session get "$SESSION" --json || rig session get "$SESSION"

say "shell into the session"
SHELL_OUT="$(rig shell "$SESSION" --script 'echo RIG_E2E_SHELL_OK; pwd; echo HOME=$HOME')"
echo "$SHELL_OUT"
must_contain "$SHELL_OUT" "RIG_E2E_SHELL_OK" "shell ran inside the session"
must_contain "$SHELL_OUT" "/home/agent/workdir" "shell cwd is /home/agent/workdir"

say "web: healthz + summary page"
# The local background runtime serves TLS with a self-signed cert.
HEALTH="$(curl -fsS -k "https://127.0.0.1:${PORT}/healthz")"
echo "$HEALTH"
must_contain "$HEALTH" '"ok":true' "healthz ok"

SUMMARY="$(curl -fsS -k "https://127.0.0.1:${PORT}/")"
must_contain "$SUMMARY" "Sessions on this host" "summary page renders"

say "web: session detail via login ticket"
LOGIN_URL="$(printf '%s\n' "$CREATE" | grep -oE "https?://[^[:space:]]*/sessions/[^[:space:]]+login=[^[:space:]]+" | head -n1 || true)"
if [ -n "$LOGIN_URL" ]; then
  curl -fsS -k -c /tmp/rig-e2e-cookies -b /tmp/rig-e2e-cookies -L "$LOGIN_URL" -o /tmp/rig-e2e-detail.html
  must_contain "$(cat /tmp/rig-e2e-detail.html)" "session-chrome" "detail page renders after login"
  # Replay of the one-time ticket must be rejected.
  code="$(curl -sk -o /dev/null -w '%{http_code}' "$LOGIN_URL")"
  [ "$code" = "401" ] || fail "replayed login ticket returned $code, want 401"
  ok "login ticket is one-time (replay 401)"
else
  echo "  (no login link in create output — skipping detail page check)"
fi

say "stop runtime"
rig runtime stop || true

say "PASS: end-to-end"
