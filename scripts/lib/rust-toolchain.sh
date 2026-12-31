#!/usr/bin/env bash
#
# The one copy of the pinned Rust toolchain the release builds compile with.
#
# rust-overlay and nixpkgs are rev-pinned so nothing re-resolves mid-build, and
# the release is the one in rust-toolchain.toml. Nix, YAML and TOML cannot read
# a shared file, so the places that must name the same release and revs are
# listed in scripts/check-rust-toolchain.sh; this file is one of them, and the
# shell scripts that build a release binary read it from here instead of
# carrying a copy each.
#
# Sourced, not executed.
#
# Usage:
#   source "$root/scripts/lib/rust-toolchain.sh"
#   rust_shell '<targets>' '<extra packages>' <command...>

# rust_shell <rust-targets> <extra-packages> <command...>
#
# Runs `<command…>` inside a nix shell holding the pinned Rust toolchain with
# `<rust-targets>` installed, next to `<extra-packages>`.
#
# `<rust-targets>` is a space-separated list of target triples; `<extra-packages>`
# is the body of a nix list, spliced as written (a caller passes
# `pkgs.stdenv.cc pkgs.pkgsCross.musl64.stdenv.cc`).
#
# The command replaces this shell (`exec`), so nothing after the call runs.
rust_shell() {
  local targets="$1" extra="$2" target quoted_targets=""
  shift 2
  for target in $targets; do
    quoted_targets="$quoted_targets \"$target\""
  done
  exec nix --extra-experimental-features 'nix-command flakes' shell --impure --expr '
let
  overlay = import (builtins.getFlake "github:oxalica/rust-overlay/a1f0647af3cee99ebb5588c72b326ec46437bd9f");
  pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/d2f67949798825fe853f7c5d0492b8bf016d3f88") { overlays = [ overlay ]; };
  rust = pkgs.rust-bin.stable."1.101.0".default.override {
    targets = ['"$quoted_targets"'];
  };
in [ rust '"$extra"' ]
' -c "$@"
}

# macos_open_sdk <repo-root>
#
# Builds nix/macos-open-sdk.nix (a licence-clean macOS SDK) against the pinned
# nixpkgs and prints its store path, for SDKROOT in the macOS cross-build.
macos_open_sdk() {
  local root="$1"
  nix --extra-experimental-features 'nix-command flakes' build --no-link --print-out-paths --impure --expr '
let
  pkgs = import (builtins.getFlake "github:NixOS/nixpkgs/d2f67949798825fe853f7c5d0492b8bf016d3f88") { };
in import (/. + "'"$root"'/nix/macos-open-sdk.nix") { inherit pkgs; }
'
}
