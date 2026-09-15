# Shell layer — bashInteractive on PATH for rig shell PTY.
{ lib, pkgs, ... }:
{
    description = "Interactive bash for rig shell PTY.";

    packages = [
      pkgs.bashInteractive
    ];
}
