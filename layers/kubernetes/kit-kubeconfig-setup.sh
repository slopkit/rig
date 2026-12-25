#!/usr/bin/env bash
# Materialized helper: write KUBECONFIG_CONTENT into $HOME/.kube/config.
set -euo pipefail
if [ -z "${KUBECONFIG_CONTENT:-}" ]; then
  echo "kit-kubeconfig-setup: KUBECONFIG_CONTENT is empty" >&2
  exit 1
fi
DIR="${KIT_KUBECONFIG_DIR:-$HOME/.kube}"
mkdir -p "$DIR"
chmod 700 "$DIR"
FILE="$DIR/config"
umask 077
printf '%s\n' "$KUBECONFIG_CONTENT" > "$FILE"
chmod 600 "$FILE"
echo "kit-kubeconfig-setup: kubeconfig ready at $FILE" >&2
echo "export KUBECONFIG=$(printf %q "$FILE")"
if [ -n "${KUBE_NAMESPACE:-}" ]; then
  echo "export KUBE_NAMESPACE=$(printf %q "$KUBE_NAMESPACE")"
fi
