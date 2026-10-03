#!/usr/bin/env bash
# Run the full rig end-to-end test inside a fresh, privileged container.
#
# A throwaway container keeps pulled images, nix-portable, session roots and
# the runtime database off the developer machine entirely.
#
# Usage:
#   tests/e2e/run.sh                       # install the published rig, test it
#   RIG_E2E_AGENT=repo.slopkit.dev/support:latest tests/e2e/run.sh
#   RIG_E2E_SOURCE=bin \
#     RIG_E2E_RIG_BIN=dist/rig-linux-x64 \
#     RIG_E2E_RUNTIME_BIN=dist/rig-runtime-linux-x64 tests/e2e/run.sh
#
# Not part of CI: it needs network, Docker/Podman root, and several minutes.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

CONTAINER="${RIG_E2E_CONTAINER:-}"
if [ -z "$CONTAINER" ]; then
  if command -v docker >/dev/null 2>&1; then CONTAINER=docker
  elif command -v podman >/dev/null 2>&1; then CONTAINER=podman
  else echo "rig e2e: need docker or podman" >&2; exit 1
  fi
fi

IMAGE="${RIG_E2E_IMAGE:-docker.io/library/debian:bookworm-slim}"
SOURCE="${RIG_E2E_SOURCE:-install}"
AGENT="${RIG_E2E_AGENT:-repo.slopkit.dev/deepwriter:latest}"
SESSION="${RIG_E2E_SESSION:-e2e-$(date +%s)}"

tmp="$(mktemp -d)"
cleanup() { rm -rf "$tmp"; }
trap cleanup EXIT

args=(
  run --rm
  --privileged
  -i
  --hostname rig-e2e
  -e "RIG_E2E_SOURCE=$SOURCE"
  -e "RIG_E2E_AGENT=$AGENT"
  -e "RIG_E2E_SESSION=$SESSION"
  -e "RIG_E2E_PORT=${RIG_E2E_PORT:-18080}"
  -e "RIG_E2E_INSTALL_URL=${RIG_E2E_INSTALL_URL:-https://rig.slopkit.dev/install.sh}"
  -e "RIG_VERSION=${RIG_VERSION:-latest}"
  -e "RIG_GITLAB_HOST=${RIG_GITLAB_HOST:-gitlab.techtailors.net}"
  -v "$here:/e2e:ro"
)

if [ "$SOURCE" = "bin" ]; then
  : "${RIG_E2E_RIG_BIN:?set RIG_E2E_RIG_BIN when RIG_E2E_SOURCE=bin}"
  : "${RIG_E2E_RUNTIME_BIN:?set RIG_E2E_RUNTIME_BIN when RIG_E2E_SOURCE=bin}"
  mkdir -p "$tmp/bin"
  cp "$RIG_E2E_RIG_BIN" "$tmp/bin/rig"
  cp "$RIG_E2E_RUNTIME_BIN" "$tmp/bin/rig-runtime"
  chmod +x "$tmp/bin/rig" "$tmp/bin/rig-runtime"
  args+=(
    -v "$tmp/bin:/opt/rig:ro"
    -e "RIG_E2E_RIG_BIN=/opt/rig/rig"
    -e "RIG_E2E_RUNTIME_BIN=/opt/rig/rig-runtime"
  )
fi

echo "rig e2e: $CONTAINER $IMAGE (source=$SOURCE agent=$AGENT session=$SESSION)"
"$CONTAINER" "${args[@]}" "$IMAGE" bash /e2e/in-container.sh
code=$?
echo "rig e2e: exit $code"
exit "$code"
