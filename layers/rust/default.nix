{ lib, pkgs, ... }:
{
    description = "Rust toolchain: rustc, cargo, clippy, rustfmt.";

    packages = [
      pkgs.rustc
      pkgs.cargo
      pkgs.clippy
      pkgs.rustfmt
    ];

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
