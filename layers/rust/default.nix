{ lib, pkgs, ... }:
let
  # The engine imports a layer as a plain module with only `pkgs` and `layers` in
  # scope (modules/agent/lib.nix), so a layer has no flake input to take a
  # toolchain from. Fetch the overlay from a rev-pinned flake reference instead:
  # the rev means the evaluation never re-resolves, so the toolchain cannot move
  # under a session.
  #
  # The release is the same one rust-toolchain.toml, .gitlab-ci.yml,
  # scripts/lib/rust-toolchain.sh and devenv.nix pin;
  # scripts/check-rust-toolchain.sh fails when they disagree.
  rustOverlay = import (builtins.getFlake "github:oxalica/rust-overlay/67f1944c7c99d8dbb57fa3d83043bc0a92cbcc56");
  rust = (pkgs.extend rustOverlay).rust-bin.stable."1.99.1".default;
in
{
    description = "Rust toolchain: rustc, cargo, clippy, rustfmt (one pinned stable release).";

    # The default profile carries rustc, cargo, clippy and rustfmt.
    packages = [ rust ];

    sandbox = {
      network.allow = [
        { domain = "crates.io"; }
        { domain = "static.crates.io"; }
        { domain = "index.crates.io"; }
        { domain = "static.rust-lang.org"; }
        { domain = "github.com"; }
        { domain = "*.githubusercontent.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
