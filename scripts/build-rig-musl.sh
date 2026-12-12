#!/usr/bin/env bash
#
# Build a portable, statically linked `rig` CLI for a Linux musl target.
#
# The host rustc from nixpkgs has no musl std, so this uses a nix-provided Rust
# toolchain built with the musl targets (rust-overlay) plus the matching musl
# cross linker, and a host `cc` for build scripts. The toolchain, the two
# rev-pinned flakes and the release live in scripts/lib/rust-toolchain.sh, the
# one copy the release scripts read (scripts/check-rust-toolchain.sh checks the
# pins).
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

# `pkgs.stdenv.cc` is the host cc for build scripts and proc-macros; the two
# `pkgsCross` entries are the x86_64 and aarch64 musl linkers. The toolchain
# and the rev-pinned flakes come from the shared file.
# shellcheck disable=SC1091
source "$root/scripts/lib/rust-toolchain.sh"
rust_shell "x86_64-unknown-linux-musl aarch64-unknown-linux-musl" \
  "pkgs.stdenv.cc pkgs.pkgsCross.musl64.stdenv.cc pkgs.pkgsCross.aarch64-multiplatform-musl.stdenv.cc" \
  bash -c "
  set -euo pipefail
  export $cc_env=$cc
  export $linker_env=$cc
  $cargo_build --manifest-path '$root/rig-cli/Cargo.toml' --release --target '$target'
  install -m 0755 '$CARGO_TARGET_DIR/$target/release/rig' '$out'
"
