#!/usr/bin/env bash
# Hunt end-to-end tests of the runtime's web UI (e2e/, docs/e2e.md).
#
#   scripts/test-e2e.sh                       start a local runtime, run the Scenarios, stop it
#   RIG_RUNTIME_URL=https://… RIG_RUNTIME_TOKEN=… scripts/test-e2e.sh
#                                             test that runtime instead (starts nothing)
#   scripts/test-e2e.sh -t @smoke             arguments go to `hunt run`
#
# Local mode needs a dev shell (`devenv shell`: cargo, nix, bubblewrap, node)
# and builds `rig` and `rig-runtime` from this checkout unless RIG_BIN and
# RIG_RUNTIME_BIN name binaries. It then makes the `echo` agent (agents/echo,
# a scripted agent without an LLM) a pulled agent of the runtime by exporting
# it and importing the file into the runtime's own data directory, because the
# Sessions page can only start agents the runtime has pulled or a catalog lists.
#
# Both modes need agent-browser (with a Chrome it can find) and hunt. hunt comes
# from $HUNT_BIN, else PATH, else the released binary, downloaded once into the
# cache directory.
#
# Knobs: RIG_E2E_DIR (state, default .rig-e2e/), RIG_E2E_PORT (default: a free
# port), RIG_E2E_HUNT_VERSION (released hunt to download, default 0.1.0),
# HUNT_BIN, RIG_BIN, RIG_RUNTIME_BIN.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

STATE="${RIG_E2E_DIR:-$ROOT/.rig-e2e}"
HUNT_VERSION="${RIG_E2E_HUNT_VERSION:-0.1.0}"
mkdir -p "$STATE"

say() { printf '==> %s\n' "$*"; }
die() { printf 'test-e2e: %s\n' "$*" >&2; exit 1; }

# --- tools -------------------------------------------------------------------

command -v agent-browser >/dev/null 2>&1 \
  || die "agent-browser is not on PATH (nix profile install nixpkgs#agent-browser, then 'agent-browser install' unless a Chrome is already set up)"
command -v node >/dev/null 2>&1 || die "node is not on PATH (use 'devenv shell')"

if [ -n "${HUNT_BIN:-}" ]; then
  HUNT="$HUNT_BIN"
elif command -v hunt >/dev/null 2>&1; then
  HUNT="$(command -v hunt)"
else
  HUNT="$STATE/hunt-$HUNT_VERSION"
  if [ ! -x "$HUNT" ]; then
    say "downloading hunt $HUNT_VERSION (a self-extracting binary; no Nix needed)"
    curl -fsSL -o "$HUNT.part" \
      "https://gitlab.techtailors.net/api/v4/projects/slopkit%2Fhunt/packages/generic/hunt/$HUNT_VERSION/hunt-linux-amd64"
    chmod +x "$HUNT.part"
    mv "$HUNT.part" "$HUNT"
  fi
fi
say "hunt: $("$HUNT" --version)"

# The Step SDK, @slopkit/hunt, comes from the slopkit/hunt npm registry (e2e/.npmrc).
if [ ! -d e2e/node_modules/@slopkit/hunt ]; then
  say "npm ci (e2e)"
  (cd e2e && npm ci --no-audit --no-fund)
fi

# --- the runtime under test --------------------------------------------------

RUNTIME_PID=""
cleanup() {
  status=$?
  if [ -n "$RUNTIME_PID" ] && kill -0 "$RUNTIME_PID" 2>/dev/null; then
    say "stopping the runtime (pid $RUNTIME_PID)"
    kill -TERM "$RUNTIME_PID" 2>/dev/null || true
    for _ in $(seq 1 50); do kill -0 "$RUNTIME_PID" 2>/dev/null || break; sleep 0.2; done
    kill -KILL "$RUNTIME_PID" 2>/dev/null || true
  fi
  if [ "$status" -ne 0 ] && [ -n "$RUNTIME_PID" ] && [ -f "$STATE/runtime.log" ]; then
    echo "--- last lines of $STATE/runtime.log ---" >&2
    tail -n 30 "$STATE/runtime.log" >&2 || true
  fi
  exit "$status"
}
trap cleanup EXIT

if [ -n "${RIG_RUNTIME_URL:-}" ]; then
  : "${RIG_RUNTIME_TOKEN:?RIG_RUNTIME_TOKEN must go with RIG_RUNTIME_URL}"
  say "testing the runtime at $RIG_RUNTIME_URL (not starting one)"
else
  command -v nix >/dev/null 2>&1 || die "nix is not on PATH (use 'devenv shell')"

  if [ -n "${RIG_BIN:-}" ] && [ -n "${RIG_RUNTIME_BIN:-}" ]; then
    RIG="$RIG_BIN"; RUNTIME="$RIG_RUNTIME_BIN"
  else
    BUILD=cargo
    command -v mbx >/dev/null 2>&1 && BUILD=mbx
    say "building rig and rig-runtime ($BUILD)"
    "$BUILD" build --quiet --manifest-path runtime-rs/Cargo.toml -p rig-runtime
    "$BUILD" build --quiet --manifest-path rig-cli/Cargo.toml
    RIG="${RIG_BIN:-${CARGO_TARGET_DIR:-rig-cli/target}/debug/rig}"
    RUNTIME="${RIG_RUNTIME_BIN:-${CARGO_TARGET_DIR:-runtime-rs/target}/debug/rig-runtime}"
  fi
  [ -x "$RIG" ] || die "no rig binary at $RIG"
  [ -x "$RUNTIME" ] || die "no rig-runtime binary at $RUNTIME"

  # The runtime keeps everything (its database, pulled agents, Sessions) here,
  # so it never touches the developer's own runtime.
  export RIG_DATA_DIR="$STATE/data"
  mkdir -p "$RIG_DATA_DIR"
  say "making the echo agent available to the runtime"
  "$RIG" agent export echo -o "$STATE/echo.rig"
  "$RIG" agent import "$STATE/echo.rig"

  PORT="${RIG_E2E_PORT:-$(node -e 'const s=require("net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')}"
  # A known token, new each run.
  RIG_RUNTIME_TOKEN="$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  RIG_RUNTIME_URL="http://127.0.0.1:$PORT"

  say "starting the runtime on $RIG_RUNTIME_URL"
  RIG_RUNTIME_TOKEN="$RIG_RUNTIME_TOKEN" RIG_RUNTIME_PLAIN=1 RIG_RUNTIME_PORT="$PORT" \
    "$RUNTIME" >"$STATE/runtime.log" 2>&1 &
  RUNTIME_PID=$!
  for _ in $(seq 1 100); do
    curl -fsS "$RIG_RUNTIME_URL/healthz" >/dev/null 2>&1 && break
    kill -0 "$RUNTIME_PID" 2>/dev/null || die "the runtime exited at start"
    sleep 0.2
  done
  curl -fsS "$RIG_RUNTIME_URL/healthz" >/dev/null 2>&1 || die "the runtime did not answer on $RIG_RUNTIME_URL"
fi

# --- the Scenarios -----------------------------------------------------------

export RIG_RUNTIME_URL RIG_RUNTIME_TOKEN
say "hunt run"
cd e2e
"$HUNT" run "$@"
