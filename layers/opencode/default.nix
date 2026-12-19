{ lib, pkgs, ... }:
let
  plugin = import ./plugin.nix { inherit lib pkgs; };
  # Held at OpenCode 1.18.25. OpenCode 2.x (nixpkgs from 2026-12) dropped
  # `opencode acp --cwd/--hostname/--port` and `opencode attach`, which
  # acp.sh, tty.sh and the init-home ready probe rely on. This is the nixpkgs
  # the flake locks pinned before the 2026-12-19 update; move to `pkgs.opencode`
  # once the layer is ported to the 2.x server.
  opencodePkgs = import (builtins.fetchTree {
    type = "github";
    owner = "NixOS";
    repo = "nixpkgs";
    rev = "d2f67949798825fe853f7c5d0492b8bf016d3f88";
    narHash = "sha256-pa4Q0qErvCvzCaaUph7Sm37RhR4xvPrYI8Lgz6k85+A=";
  }) { system = pkgs.stdenv.hostPlatform.system; };
  opencode = opencodePkgs.opencode;
  generate = import ./files.nix;
  pluginVersion = (builtins.fromJSON (builtins.readFile ./plugin/package.json)).dependencies."@opencode-ai/plugin";
  pluginPackageJson = builtins.toJSON {
    name = "opencode-plugin-deps";
    private = true;
    dependencies."@opencode-ai/plugin" = pluginVersion;
  } + "\n";
in
{
  description = "OpenCode harness: CLI, ACP session service, and generated vendor configuration.";
  packages = [ opencode plugin ];
  # Runtime session/history state (auth, sessions, message store) under
  # `$HOME`, preserved across archive→recycle. Config and plugins under
  # `~/.config` are re-materialized, not kept.
  lifecycle.keepPaths = [ "~/.local/share/opencode" ];
  materializeGenerator = args:
    let generated = generate args;
    in generated // {
      files = generated.files // {
        ".config/opencode/package.json" = pluginPackageJson;
        ".opencode/package.json" = pluginPackageJson;
      };
      sourceFiles = generated.sourceFiles // {
        ".config/opencode/package-lock.json" = ./plugin/package-lock.json;
        ".opencode/package-lock.json" = ./plugin/package-lock.json;
      };
      copies = {
        ".config/opencode/node_modules" = "${plugin}/lib/node_modules";
        ".opencode/node_modules" = "${plugin}/lib/node_modules";
      };
      initCapture = [
        ".config/opencode"
        ".opencode"
        ".cache/opencode"
      ];
    };
  services.opencode = {
    command = [ "bash" "./harness/opencode/acp.sh" ];
    env.OPENCODE_ACP_LISTEN = "127.0.0.1:4096";
    ready = { tcp = "127.0.0.1:4096"; timeoutMs = 60000; };
    work = { kind = "acp"; };
  };
  tty = {
    command = [ "bash" "./harness/opencode/tty.sh" ];
    service = "opencode";
  };
  files."harness/opencode/acp.sh".source = ./acp.sh;
  files."harness/opencode/tty.sh".source = ./tty.sh;
}
