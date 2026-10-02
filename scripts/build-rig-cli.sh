#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out_dir="${1:-$root/dist}"
mkdir -p "$out_dir"

cargo build --manifest-path "$root/rig-cli/Cargo.toml" --release
install -m 0755 "$root/rig-cli/target/release/rig" "$out_dir/rig"
printf '%s\n' "$out_dir/rig"
