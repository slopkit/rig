# Shell layer — bashInteractive on PATH for rig shell PTY.
{ lib, pkgs, ... }:
{
  agent.layers.shell = {
    enable = lib.mkDefault false;
    description = "Interactive bash for rig shell PTY.";

    packages = [
      pkgs.bashInteractive
    ];
  };
}
