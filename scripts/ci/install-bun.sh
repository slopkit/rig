#!/usr/bin/env bash
# Sourced, not executed. Install bun 1.4.0 on a NixOS runner and the workspace
# dependencies, leaving `bun` on PATH for the rest of the job:
#
#   . scripts/ci/install-bun.sh
#
# The official installer needs unzip to unpack, and its glibc binary needs
# patchelf to run on NixOS (same as the Dockerfile). Do not use nixpkgs.bun.
# Sets `-euo pipefail` in the calling shell, as the job always has.
#
# Reads: BUN_INSTALL (default ~/.bun).
set -euo pipefail

if ! command -v nix >/dev/null 2>&1; then
  echo "ERROR: nix is required to prepare bun on this runner"
  exit 1
fi
unzip_bin="$(nix-build --no-out-link -E 'with import <nixpkgs> {}; unzip')"
patchelf_bin="$(nix-build --no-out-link -E 'with import <nixpkgs> {}; patchelf')"
tar_bin="$(nix-build --no-out-link -E 'with import <nixpkgs> {}; gnutar')"
gzip_bin="$(nix-build --no-out-link -E 'with import <nixpkgs> {}; gzip')"
gcc_lib="$(nix-build --no-out-link -E 'with import <nixpkgs> {}; stdenv.cc.cc.lib')/lib"
export PATH="$unzip_bin/bin:$patchelf_bin/bin:$tar_bin/bin:$gzip_bin/bin:$PATH"
export BUN_INSTALL="${BUN_INSTALL:-$HOME/.bun}"
export PATH="$BUN_INSTALL/bin:$PATH"
if bun --version 2>/dev/null | grep -qx '1.4.0'; then
  echo "reusing bun 1.4.0 at $BUN_INSTALL"
else
  rm -rf "$BUN_INSTALL"
  curl -fsSL https://bun.sh/install | bash -s bun-v1.4.0
  bun_bin="$BUN_INSTALL/bin/bun"
  interp="$(patchelf --print-interpreter "$(command -v nix)")"
  patchelf --set-interpreter "$interp" --set-rpath "$gcc_lib:$(dirname "$interp")" "$bun_bin"
fi
bun --version
bun install --frozen-lockfile
