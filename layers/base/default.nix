# Base layer — shared agent runtime conventions.
{ lib, pkgs, ... }:
let
  # argv0-dispatch: only expose `vi`, not the rest of busybox (would collide
  # with coreutils on the session root).
  busyboxVi = pkgs.runCommand "busybox-vi" { } ''
    mkdir -p "$out/bin"
    ln -s ${pkgs.busybox}/bin/busybox "$out/bin/vi"
  '';
in
{
    description = "Shared agent runtime: curl, jq, find, htop, grep, sed, vi, nano, which, clear, CA certs, and agentfile conventions.";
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
      pkgs.gnused
      busyboxVi
      pkgs.nano
      pkgs.which
      pkgs.ncurses
      pkgs.cacert
    ];
}
