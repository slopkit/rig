# Shell layer — bashInteractive on PATH for devenv + kit attach PTY.
{ lib, pkgs, ... }:
{
  agent.layers.shell = {
    enable = lib.mkDefault false;
    description = "Interactive bash for kit attach PTY (via packages materialize).";

    packages = [ pkgs.bashInteractive ];
  };
}
