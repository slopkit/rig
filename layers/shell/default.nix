# Shell layer — bashInteractive + python311 on PATH for devenv + kit attach PTY.
{ lib, pkgs, ... }:
{
  agent.layers.shell = {
    enable = lib.mkDefault false;
    description = "Interactive bash for kit attach PTY; Python on packages (+ devenv languages in devenv.nix).";

    packages = [
      pkgs.bashInteractive
      pkgs.python311
    ];
  };
}
