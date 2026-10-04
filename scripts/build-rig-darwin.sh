#!/usr/bin/env bash
#
# Cross-compile `rig` to macOS from Linux using zig (via cargo-zigbuild).
#
# No Apple SDK is required: `keyring` is disabled on macOS (see Cargo.toml), so
# the final link needs only the libc stubs that zig bundles. `RIG_RUNTIME_DOWNLOAD_URL`,
# when set, is baked into the binary by `rig-cli/build.rs`.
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

exec nix --extra-experimental-features 'nix-command flakes' shell --impure --expr '
let
  overlay = import (builtins.getFlake "github:oxalica/rust-overlay");
  pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/nixos-unstable") { overlays = [ overlay ]; };
  rust = pkgs.rust-bin.stable.latest.default.override {
    targets = [ "aarch64-apple-darwin" "x86_64-apple-darwin" ];
  };
in [ rust pkgs.cargo-zigbuild pkgs.zig pkgs.stdenv.cc ]
' -c bash -c "
  set -euo pipefail
  cargo zigbuild --manifest-path '$root/rig-cli/Cargo.toml' --release --target '$target'
  install -m 0755 '$CARGO_TARGET_DIR/$target/release/rig' '$out'
"
