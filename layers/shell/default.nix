# Shell layer — bashInteractive on PATH for rig attach PTY.
{ lib, pkgs, ... }:
{
  agent.layers.shell = {
    enable = lib.mkDefault false;
    description = "Interactive bash for rig attach PTY.";

    packages = [
      pkgs.bashInteractive
    ];
  };
}
