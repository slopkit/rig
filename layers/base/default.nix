# Base layer — shared agent runtime conventions.
{ pkgs, ... }:
let
  # argv0-dispatch: only expose `vi`, not the rest of busybox (would collide
  # with coreutils on the session root).
  busyboxVi = pkgs.runCommand "busybox-vi" { } ''
    mkdir -p "$out/bin"
    ln -s ${pkgs.busybox}/bin/busybox "$out/bin/vi"
  '';
in
{
  description = "Shared agent runtime: curl, jq, find, ps, htop, grep, sed, tar, gzip, file, getent, vi, nano, which, clear, CA certs, and agentfile conventions.";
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
    # What an agent reaches for to see and end what it started (`ps`, `pgrep`,
    # `pkill`), to unpack a download, and to ask what a file or a host is.
    pkgs.procps
    pkgs.gnutar
    pkgs.gzip
    pkgs.file
    pkgs.getent
    pkgs.gnugrep
    pkgs.gnused
    busyboxVi
    pkgs.nano
    pkgs.which
    pkgs.ncurses
    pkgs.cacert
  ];
}
