#!/usr/bin/env bash
#
# Build a portable, statically linked `rig` CLI (x86_64-unknown-linux-musl).
#
# The host rustc from nixpkgs has no musl std, so this uses a nix-provided Rust
# toolchain built with the musl target (rust-overlay) plus the musl cross
# linker. `RIG_RUNTIME_DOWNLOAD_URL`, when set, is baked into the binary by
# `rig-cli/build.rs` so an MR build pulls the runtime from the same pipeline.
#
# Usage: [RIG_RUNTIME_DOWNLOAD_URL=…] scripts/build-rig-musl.sh [out-path]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:-$root/dist/rig-linux-x64}"
target="x86_64-unknown-linux-musl"

mkdir -p "$(dirname "$out")"

exec nix --extra-experimental-features 'nix-command flakes' shell --impure --expr '
let
  overlay = import (builtins.getFlake "github:oxalica/rust-overlay");
  pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/nixos-unstable") { overlays = [ overlay ]; };
  rust = pkgs.rust-bin.stable.latest.default.override { targets = [ "x86_64-unknown-linux-musl" ]; };
in [
  rust
  pkgs.stdenv.cc              # host `cc` for build scripts / proc-macros
  pkgs.pkgsCross.musl64.stdenv.cc  # musl linker for the final target
]
' -c bash -c "
  set -euo pipefail
  export CC_x86_64_unknown_linux_musl=x86_64-unknown-linux-musl-cc
  export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=x86_64-unknown-linux-musl-cc
  cargo build --manifest-path '$root/rig-cli/Cargo.toml' --release --target '$target'
  install -m 0755 '$root/rig-cli/target/$target/release/rig' '$out'
  '$out' version
"
