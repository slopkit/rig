#!/usr/bin/env bash
# Print a fresh 64-hex-character runtime token (32 random bytes) for a review
# deploy. Reads no environment variables.
set -euo pipefail

token="$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
if [ "${#token}" -ne 64 ]; then
  echo "ERROR: failed to generate RIG_RUNTIME_TOKEN" >&2
  exit 1
fi
printf '%s\n' "$token"
