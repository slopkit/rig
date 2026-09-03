# Base layer — shared agent runtime conventions.
{ lib, pkgs, ... }:
{
  agent.layers.base = {
    enable = lib.mkDefault false;
    description = "Shared agent runtime: curl, jq, find, htop, grep, vi, nano, which, clear, CA certs, and agentfile conventions.";
    image = "repo.slopkit.dev/base:latest";

    skills = [
      {
        name = "agentfile-base";
        path = ./SKILL.md;
      }
    ];

    packages = [
      pkgs.curl
      pkgs.jq
      pkgs.findutils
      pkgs.htop
      pkgs.gnugrep
      pkgs.vim
      pkgs.nano
      pkgs.which
      pkgs.ncurses
      pkgs.cacert
    ];
  };
}
