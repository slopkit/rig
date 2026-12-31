# nixpkgs' rustPlatform with the Rust of rust-toolchain.toml, for the programs
# that Nix builds: nix/rig.nix and layers/pile.
#
# A layer has no flake input to take rust-overlay from (layers/rust says why), so
# it comes by its revision; scripts/check-rust-toolchain.sh checks it.
{ buildPackages, makeRustPlatform }:
let
  overlay = builtins.getFlake "github:oxalica/rust-overlay/a1f0647af3cee99ebb5588c72b326ec46437bd9f";
  rust = (overlay.lib.mkRustBin { } buildPackages).fromRustupToolchainFile ../rust-toolchain.toml;
in
makeRustPlatform {
  cargo = rust;
  rustc = rust;
}
