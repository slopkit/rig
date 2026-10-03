#!/usr/bin/env bash
# Measure the size and boot time of an already-built `rig` binary.
# Usage: rig-cli-metrics.sh [path-to-rig]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="${1:-$root/rig-cli/target/release/rig}"

if [ ! -x "$bin" ]; then
  printf 'rig-cli-metrics: not found or not executable: %s\n' "$bin" >&2
  exit 1
fi

if size="$(stat -c '%s' "$bin" 2>/dev/null)"; then
  :
else
  size="$(stat -f '%z' "$bin")"
fi
printf 'binary: %s (%s bytes)\n' "$bin" "$size"

if command -v hyperfine >/dev/null 2>&1; then
  hyperfine --warmup 3 "$bin version" "$bin --help"
else
  printf '%s\n' 'hyperfine not found; install it for boot-time measurement'
fi
