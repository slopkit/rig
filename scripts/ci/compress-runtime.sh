#!/usr/bin/env bash
# Checksum, then gzip, each runtime binary given.
#
#   compress-runtime.sh dist/rig-runtime-linux-x64 [...]
#
# Writes <bin>.gz.sha256 (the checksum of the uncompressed binary, which is
# what the CLI verifies) and replaces <bin> with <bin>.gz. Raw binaries are
# over the upload limit. Reads no environment variables.
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: compress-runtime.sh <binary>..." >&2
  exit 2
fi
for bin in "$@"; do
  sha256sum "$bin" | awk '{print $1}' > "${bin}.gz.sha256"
  # `-n`: no timestamp in the gzip header, so identical input gives identical bytes
  gzip -9 -n "$bin"
done
