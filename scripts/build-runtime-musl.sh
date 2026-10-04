#!/usr/bin/env bash
#
# Build a portable, statically linked `rig-runtime` for a Linux musl target.
#
# Mirrors `build-rig-musl.sh`: the host rustc from nixpkgs has no musl std, so
# this uses a rust-overlay toolchain with the musl targets plus the musl cross
# linker, and a host `cc` for build scripts / proc-macros.
#
# Usage: scripts/build-runtime-musl.sh [target] [out]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="${1:-x86_64-unknown-linux-musl}"
out="${2:-$root/dist/$target}"

case "$target" in
  x86_64-unknown-linux-musl)
    cc_env="CC_x86_64_unknown_linux_musl"
    linker_env="CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"
    cc="x86_64-unknown-linux-musl-cc"
    ;;
  aarch64-unknown-linux-musl)
    cc_env="CC_aarch64_unknown_linux_musl"
    linker_env="CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER"
    cc="aarch64-unknown-linux-musl-cc"
    ;;
  *)
    echo "unsupported target: $target (want x86_64-unknown-linux-musl or aarch64-unknown-linux-musl)" >&2
    exit 2
    ;;
esac

mkdir -p "$(dirname "$out")"

# Persistent, per-target cargo caches on the runner's home volume. The target
# dir is per triple, so the CLI and runtime builds for the same target share
# compiled dependencies.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cache/rig-cargo/home}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rig-cargo/$target}"

exec nix --extra-experimental-features 'nix-command flakes' shell --impure --expr '
let
  overlay = import (builtins.getFlake "github:oxalica/rust-overlay");
  pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/nixos-unstable") { overlays = [ overlay ]; };
  rust = pkgs.rust-bin.stable.latest.default.override {
    targets = [ "x86_64-unknown-linux-musl" "aarch64-unknown-linux-musl" ];
  };
in [
  rust
  pkgs.stdenv.cc
  pkgs.pkgsCross.musl64.stdenv.cc
  pkgs.pkgsCross.aarch64-multiplatform-musl.stdenv.cc
]
' -c bash -c "
  set -euo pipefail
  export $cc_env=$cc
  export $linker_env=$cc
  cargo build --manifest-path '$root/runtime-rs/Cargo.toml' --release -p rig-runtime --target '$target'
  install -m 0755 '$CARGO_TARGET_DIR/$target/release/rig-runtime' '$out'
"
