#!/usr/bin/env bash
# Materialized helper: load GIT_SSH_PRIVATE_KEY into a temp key file for git.
set -euo pipefail
if [ -z "${GIT_SSH_PRIVATE_KEY:-}" ]; then
  echo "kit-ssh-setup: GIT_SSH_PRIVATE_KEY is empty" >&2
  exit 1
fi
DIR="${KIT_SSH_DIR:-$(mktemp -d /tmp/kit-ssh-XXXXXX)}"
KEY="$DIR/id_ed25519"
umask 077
printf '%s\n' "$GIT_SSH_PRIVATE_KEY" > "$KEY"
chmod 600 "$KEY"
# Normalize if the secret used literal \n
if grep -q '\\n' "$KEY" 2>/dev/null && ! grep -q 'BEGIN' "$KEY"; then
  sed 's/\\n/\n/g' "$KEY" > "$KEY.norm" && mv "$KEY.norm" "$KEY"
  chmod 600 "$KEY"
fi
export GIT_SSH_COMMAND="ssh -i $KEY -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new"
export KIT_SSH_DIR="$DIR"
echo "kit-ssh-setup: key ready at $KEY" >&2
echo "export GIT_SSH_COMMAND=$(printf %q "$GIT_SSH_COMMAND")"
echo "export KIT_SSH_DIR=$(printf %q "$DIR")"
