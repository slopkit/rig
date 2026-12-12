#!/usr/bin/env bash
#
# Cross-compile `rig` to macOS from Linux using zig (via cargo-zigbuild).
#
# No Apple SDK is required: `keyring` is disabled on macOS (see Cargo.toml), so
# the final link needs only the libc stubs that zig bundles.
# `RIG_RUNTIME_DOWNLOAD_URL`, when set, is baked into the binary by
# `rig-cli/build.rs`. The toolchain and the rev-pinned flakes come from
# scripts/lib/rust-toolchain.sh, the one copy the release scripts read
# (scripts/check-rust-toolchain.sh checks the pins).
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

# Persistent, per-target cargo caches on the runner's home volume.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cache/rig-cargo/home}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rig-cargo/$target}"

# `pkgs.cargo-zigbuild` and `pkgs.zig` are the cross linker; `pkgs.stdenv.cc`
# is the host cc for build scripts and proc-macros.
# shellcheck disable=SC1091
source "$root/scripts/lib/rust-toolchain.sh"
rust_shell "aarch64-apple-darwin x86_64-apple-darwin" \
  "pkgs.cargo-zigbuild pkgs.zig pkgs.stdenv.cc" \
  bash -c "
  set -euo pipefail
  cargo zigbuild --manifest-path '$root/rig-cli/Cargo.toml' --release --target '$target'
  install -m 0755 '$CARGO_TARGET_DIR/$target/release/rig' '$out'
"
