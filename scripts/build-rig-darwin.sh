#!/usr/bin/env bash
#
# Build `rig` for a macOS target. Run this on a macOS host (or a runner that
# has an Apple SDK); unlike the Linux musl builds, it cannot be cross-built on
# the Linux/NixOS runners. `RIG_RUNTIME_DOWNLOAD_URL`, when set, is baked into
# the binary by `rig-cli/build.rs`.
#
# Usage: [RIG_RUNTIME_DOWNLOAD_URL=…] scripts/build-rig-darwin.sh [target] [out]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="${1:-aarch64-apple-darwin}"
out="${2:-$root/dist/rig-darwin-arm64}"

case "$target" in
  aarch64-apple-darwin | x86_64-apple-darwin) ;;
  *)
    echo "unsupported target: $target (want aarch64-apple-darwin or x86_64-apple-darwin)" >&2
    exit 2
    ;;
esac

mkdir -p "$(dirname "$out")"

rustup target add "$target" >/dev/null 2>&1 || true
cargo build --manifest-path "$root/rig-cli/Cargo.toml" --release --target "$target"
install -m 0755 "$root/rig-cli/target/$target/release/rig" "$out"
"$out" version
