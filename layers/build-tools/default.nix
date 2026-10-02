{ lib, pkgs, ... }:
{
    description = "Build toolchain and linters: GNU make, gcc, pkg-config, shellcheck, shfmt.";

    packages = [
      pkgs.gnumake
      pkgs.gcc
      pkgs.pkg-config
      pkgs.shellcheck
      pkgs.shfmt
    ];

    sandbox = {
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
