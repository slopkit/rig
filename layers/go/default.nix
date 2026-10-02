{ lib, pkgs, ... }:
{
    description = "Go toolchain and gopls language server.";

    packages = [
      pkgs.go
      pkgs.gopls
    ];

    sandbox = {
      network.allow = [
        { domain = "proxy.golang.org"; }
        { domain = "sum.golang.org"; }
        { domain = "storage.googleapis.com"; }
        { domain = "go.dev"; }
        { domain = "github.com"; }
        { domain = "*.githubusercontent.com"; }
      ];
      fs.writeAllow = [ "/workspace" "/home/agent" ];
    };
}
