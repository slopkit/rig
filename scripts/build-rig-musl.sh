#!/usr/bin/env bash
#
# Build a portable, statically linked `rig` CLI for a Linux musl target.
#
# The host rustc from nixpkgs has no musl std, so this uses a nix-provided Rust
# toolchain built with the musl targets (rust-overlay) plus the matching musl
# cross linker, and a host `cc` for build scripts. The nightlies come from the
# one date in rust-toolchain.toml, and both flake references are rev-pinned so
# nothing re-resolves mid-build (scripts/check-rust-toolchain.sh checks both).
# `RIG_RUNTIME_DOWNLOAD_URL`, when set, is baked into the binary by
# `rig-cli/build.rs` so an MR build pulls the runtime from the same pipeline.
#
# Usage: [RIG_RUNTIME_DOWNLOAD_URL=…] scripts/build-rig-musl.sh [target] [out]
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

# Persistent, per-target cargo caches on the runner's home volume: re-builds
# reuse compiled dependencies instead of rebuilding them. `CARGO_HOME` is
# shared (cargo locks it); the target dir is per triple so CLI and runtime
# builds for the same target share compiled deps.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cache/rig-cargo/home}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rig-cargo/$target}"

# mr boxington (`mbx`) restores compiler outputs keyed by their inputs, so a
# dependency compiled by one job is not compiled again by the next. CI points it
# at the shared S3 bucket (scripts/install-mbx.sh, .gitlab-ci.yml); without mbx
# on PATH the build is a plain cargo build. `share_out_dir` stays off so rustc
# keeps Cargo's OUT_DIR instead of one under mbx's cache directory.
export MBX_SHARE_OUT_DIR=0
cargo_build="cargo build"
if command -v mbx >/dev/null 2>&1; then
  cargo_build="mbx build"
fi
echo "compilation cache: $cargo_build"

exec nix --extra-experimental-features 'nix-command flakes' shell --impure --expr '
let
  overlay = import (builtins.getFlake "github:oxalica/rust-overlay/4ca2963243427cb86bd6b4d9ca6010db0162a619");
  pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/d2f67949798825fe853f7c5d0492b8bf016d3f88") { overlays = [ overlay ]; };
  rust = pkgs.rust-bin.nightly."2026-10-08".default.override {
    targets = [ "x86_64-unknown-linux-musl" "aarch64-unknown-linux-musl" ];
  };
in [
  rust
  pkgs.stdenv.cc                          # host cc for build scripts / proc-macros
  pkgs.pkgsCross.musl64.stdenv.cc         # x86_64 musl linker
  pkgs.pkgsCross.aarch64-multiplatform-musl.stdenv.cc  # aarch64 musl linker
]
' -c bash -c "
  set -euo pipefail
  export $cc_env=$cc
  export $linker_env=$cc
  $cargo_build --manifest-path '$root/rig-cli/Cargo.toml' --release --target '$target'
  install -m 0755 '$CARGO_TARGET_DIR/$target/release/rig' '$out'
"
