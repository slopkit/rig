#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="$root/rig-cli/target/release/rig"

cargo build --manifest-path "$root/rig-cli/Cargo.toml" --release --quiet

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
