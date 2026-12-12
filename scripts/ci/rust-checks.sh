#!/usr/bin/env bash
# Lint (clippy, rustfmt) and test the rig-cli and runtime-rs crates with the
# pinned Rust toolchain. The release binaries are built by the build-* scripts;
# this only compiles for lints and tests.
#
# The toolchain and its rev-pinned flakes come from scripts/lib/rust-toolchain.sh
# (scripts/check-rust-toolchain.sh keeps them honest). Needs `mbx` on PATH
# (scripts/install-mbx.sh) and, in CI, the env scripts/ci/mbx-env.sh sets.
# The cargo target dir is per job (CARGO_TARGET_DIR); the registry is shared.
#
# Reads: HOME, CARGO_TARGET_DIR.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
export CARGO_HOME="$HOME/.cache/rig-cargo/home"

# shellcheck disable=SC1091
source "$root/scripts/lib/rust-toolchain.sh"
# The command is for the inner shell: nothing in it expands here.
# shellcheck disable=SC2016
rust_shell "" "pkgs.gcc" bash -c '
  set -euo pipefail
  rustc -V
  cargo -V
  mbx --version
  cargo clippy -V
  cargo fmt --version
  # Every lint verdict lands before either test build, so a rig-cli lint
  # failure cannot hide whether runtime-rs compiles (job 74974). `mbx` wraps
  # clippy and test with the same cache the release builds use.
  for manifest in rig-cli/Cargo.toml runtime-rs/Cargo.toml; do
    echo "lint: $manifest"
    mbx clippy --manifest-path "$manifest" --all-targets -- -D warnings
    cargo fmt --manifest-path "$manifest" --all -- --check
  done
  for manifest in rig-cli/Cargo.toml runtime-rs/Cargo.toml; do
    echo "test: $manifest"
    mbx test --manifest-path "$manifest"
  done
'
