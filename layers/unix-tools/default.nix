{ lib, pkgs, ... }:
{
    description = "General Unix CLI utilities: ripgrep, yq, sqlite, rsync, wget, tree, archives, openssl, imagemagick, less, tmux, direnv, starship, perl.";

    packages = [
      pkgs.ripgrep
      pkgs.yq-go
      pkgs.sqlite
      pkgs.rsync
      pkgs.wget
      pkgs.tree
      pkgs.unzip
      pkgs.zip
      pkgs.pv
      pkgs.file
      pkgs.openssl
      pkgs.xz
      pkgs.zstd
      pkgs.bzip2
      pkgs.gzip
      pkgs.gnutar
      pkgs.imagemagick
      pkgs.less
      pkgs.tmux
      pkgs.direnv
      pkgs.starship
      pkgs.perl
    ];

    sandbox = {
      network.allow = [
        { domain = "github.com"; }
        { domain = "codeload.github.com"; }
        { domain = "*.githubusercontent.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
