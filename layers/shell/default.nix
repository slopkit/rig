# Shell layer — bashInteractive on PATH for kit attach PTY.
{ lib, pkgs, ... }:
{
  agent.layers.shell = {
    enable = lib.mkDefault false;
    description = "Interactive bash for kit attach PTY.";

    packages = [
      pkgs.bashInteractive
    ];
  };
}
