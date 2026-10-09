{ lib, pkgs, ... }:
let
  # The engine imports a layer as a plain module with only `pkgs` and `layers` in
  # scope (modules/agent/lib.nix), so a layer has no flake input to take a
  # toolchain from. Fetch the overlay from a rev-pinned flake reference instead:
  # the rev means the evaluation never re-resolves, and rust-overlay refuses to
  # let a nightly date move under it.
  #
  # The date is the same one rust-toolchain.toml, .gitlab-ci.yml,
  # scripts/build-*.sh and devenv.nix pin; scripts/check-rust-toolchain.sh fails
  # when they disagree.
  rustOverlay = import (builtins.getFlake "github:oxalica/rust-overlay/4ca2963243427cb86bd6b4d9ca6010db0162a619");
  rust = (pkgs.extend rustOverlay).rust-bin.nightly."2026-10-08".default;
in
{
    description = "Rust toolchain: rustc, cargo, clippy, rustfmt (one pinned nightly).";

    # The nightly's default profile carries rustc, cargo, clippy and rustfmt.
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
