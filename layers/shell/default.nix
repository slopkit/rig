# Shell layer — interactive PTY for `kit attach`.
{ lib, pkgs, ... }:
{
  agent.layers.shell = {
    enable = lib.mkDefault false;
    description = "Interactive shell for kit attach PTY (bash).";

    # Absolute store path so runtime does not depend on host PATH / user SHELL.
    shell = "${pkgs.bashInteractive}/bin/bash";

    packages = [ pkgs.bashInteractive ];
  };
}
