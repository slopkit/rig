#!/usr/bin/env bash
# Materialized helper: write DOCKER_AUTH_CONFIG into ~/.docker/config.json.
set -euo pipefail
if [ -z "${DOCKER_AUTH_CONFIG:-}" ]; then
  echo "kit-docker-setup: DOCKER_AUTH_CONFIG is empty" >&2
  exit 1
fi
DIR="${KIT_DOCKER_DIR:-$HOME/.docker}"
mkdir -p "$DIR"
chmod 700 "$DIR"
FILE="$DIR/config.json"
umask 077
printf '%s\n' "$DOCKER_AUTH_CONFIG" > "$FILE"
chmod 600 "$FILE"
echo "kit-docker-setup: docker config ready at $FILE" >&2
echo "export DOCKER_CONFIG=$(printf %q "$DIR")"
echo "export REGISTRY_AUTH_FILE=$(printf %q "$FILE")"
