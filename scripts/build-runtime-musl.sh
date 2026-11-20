#!/usr/bin/env bash
#
# Build a portable, statically linked `rig-runtime` for a Linux musl target.
#
# Mirrors `build-rig-musl.sh`: the host rustc from nixpkgs has no musl std, so
# this uses a rust-overlay toolchain with the musl targets plus the musl cross
# linker, and a host `cc` for build scripts / proc-macros. Same pinned nightly
# date and rev-pinned flakes as the other build scripts
# (scripts/check-rust-toolchain.sh).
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

# mr boxington (`mbx`) restores compiler outputs keyed by their inputs, so a
# dependency compiled by one job is not compiled again by the next. CI points it
# at the shared S3 bucket (scripts/install-mbx.sh, .gitlab-ci.yml); without mbx
# on PATH the build is a plain cargo build.
#
# `share_out_dir` stays off: mbx would otherwise hand rustc an OUT_DIR under its
# cache directory, and a crate that embeds that path would make the shipped
# bytes depend on the cache location. The RUSTFLAGS remap below already covers
# Cargo's own OUT_DIR, which is what the deploy gate's byte identity relies on.
export MBX_SHARE_OUT_DIR=0
cargo_build="cargo build"
if command -v mbx >/dev/null 2>&1; then
  cargo_build="mbx build"
fi
echo "compilation cache: $cargo_build"

# Reproducible output: rustc embeds the checkout and cache paths it compiled
# from (panic locations, `Location` strings in dependencies), so the same source
# on a different runner or cache dir would produce different bytes. The deploy
# gate keys the runtime image on those bytes (`scripts/deploy-gate.sh`), and CI
# checks two clean builds are identical (`runtime-reproducible`).
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$root=/src --remap-path-prefix=$CARGO_HOME=/cargo --remap-path-prefix=$CARGO_TARGET_DIR=/target"

exec nix --extra-experimental-features 'nix-command flakes' shell --impure --expr '
let
  overlay = import (builtins.getFlake "github:oxalica/rust-overlay/4ca2963243427cb86bd6b4d9ca6010db0162a619");
  pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/d2f67949798825fe853f7c5d0492b8bf016d3f88") { overlays = [ overlay ]; };
  rust = pkgs.rust-bin.nightly."2026-10-08".default.override {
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
  $cargo_build --manifest-path '$root/runtime-rs/Cargo.toml' --release -p rig-runtime --target '$target'
  install -m 0755 '$CARGO_TARGET_DIR/$target/release/rig-runtime' '$out'
"
